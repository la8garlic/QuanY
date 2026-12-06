use crate::{
    archive, commands,
    document_watch::DocumentWatch,
    events::{EventBus, StatusSlots},
    files::Result,
    runtime::RuntimeProfile,
    storage::{self, Library, Session},
    windows::{self, lifecycle, session::WindowSession},
};
use quany_protocol::{
    AgentCommand, BridgeEvent, EventTopic, Failure, Manifest, Request, Response, Target,
    BODY_LIMIT, FRAME_LIMIT, MANIFEST, PIPE_PREFIX, VERSION,
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tauri::{AppHandle, Manager};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    sync::{broadcast::error::RecvError, OwnedSemaphorePermit, Semaphore},
};

/// Concurrent short-lived RPC connections. Unchanged from the original single-semaphore limit.
const RPC_PERMITS: usize = 8;
/// Concurrent long-lived event subscribers. Kept separate so a burst of watchers can never
/// starve the request/response path used by agents.
const SUBSCRIBER_PERMITS: usize = 16;
/// Budget for writing one event frame. A subscriber that cannot keep up within this window is
/// disconnected rather than being allowed to apply backpressure to the editor.
const EVENT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Idle period after which a quiet subscriber is probed for a closed pipe.
const SUBSCRIBER_IDLE_PROBE: Duration = Duration::from_secs(30);

pub struct Bridge(PathBuf);

impl Bridge {
    pub fn start(app: &AppHandle, profile: &RuntimeProfile) -> Result<()> {
        let data_dir = dunce::canonicalize(&profile.data_dir)?;
        let pipe = pipe_name(&data_dir);
        let token = new_token()?;
        let manifest = Manifest {
            protocol_version: VERSION,
            app_version: app.package_info().version.to_string(),
            pid: std::process::id(),
            mode: profile.mode.as_str().into(),
            data_dir: data_dir.clone(),
            pipe: pipe.clone(),
            token: token.clone(),
        };
        let first = tauri::async_runtime::block_on(async { listener(&pipe, true) })?;
        let path = data_dir.join(MANIFEST);
        let mut info = tempfile::NamedTempFile::new_in(&data_dir)?;
        serde_json::to_writer(info.as_file_mut(), &manifest)?;
        info.as_file().sync_all()?;
        info.persist(&path)?;
        app.manage(Self(path));

        let handle = app.clone();
        let events = app.state::<EventBus>().inner().clone();
        tauri::async_runtime::spawn(async move {
            if let Err(error) = serve(pipe, token, first, events, move |command| {
                let app = handle.clone();
                let manifest = manifest.clone();
                async move { dispatch(&app, &manifest, command).await }
            })
            .await
            {
                eprintln!("QuanY agent bridge: {error}");
            }
        });
        Ok(())
    }

    pub fn shutdown(&self) {
        match fs::remove_file(&self.0) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => eprintln!("Could not remove the agent bridge manifest: {error}"),
        }
    }
}

fn pipe_name(path: &Path) -> String {
    use std::os::windows::ffi::OsStrExt;
    let mut hash = Sha256::new();
    for unit in path.as_os_str().encode_wide() {
        hash.update(unit.to_le_bytes());
    }
    let prefix = u64::from_be_bytes(hash.finalize()[..8].try_into().expect("eight digest bytes"));
    format!("{PIPE_PREFIX}{prefix:016x}")
}

fn new_token() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(bytes
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            use std::fmt::Write;
            write!(hex, "{byte:02x}").expect("a String can be written");
            hex
        }))
}

fn listener(pipe: &str, first: bool) -> io::Result<NamedPipeServer> {
    ServerOptions::new()
        .reject_remote_clients(true)
        .first_pipe_instance(first)
        .create(pipe)
}

async fn serve<F, Fut>(
    pipe: String,
    token: String,
    mut server: NamedPipeServer,
    events: EventBus,
    dispatch: F,
) -> io::Result<()>
where
    F: Fn(AgentCommand) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = std::result::Result<Value, Failure>> + Send + 'static,
{
    let connections = Arc::new(Semaphore::new(RPC_PERMITS));
    let subscribers = Arc::new(Semaphore::new(SUBSCRIBER_PERMITS));
    loop {
        server.connect().await?;
        let connected = server;
        server = listener(&pipe, false)?;
        let Ok(permit) = connections.clone().try_acquire_owned() else {
            continue;
        };
        let dispatch = dispatch.clone();
        let token = token.clone();
        let events = events.clone();
        let subscribers = subscribers.clone();
        tauri::async_runtime::spawn(async move {
            let _ = exchange(connected, &token, &events, subscribers, permit, dispatch).await;
        });
    }
}

/// Authenticate the first frame, then either upgrade to a long-lived event stream or answer
/// one request. The short-connection permit is released before a subscription is held, so a
/// watcher never occupies an RPC slot.
async fn exchange<F, Fut>(
    mut stream: NamedPipeServer,
    token: &str,
    events: &EventBus,
    subscribers: Arc<Semaphore>,
    permit: OwnedSemaphorePermit,
    dispatch: F,
) -> io::Result<()>
where
    F: FnOnce(AgentCommand) -> Fut,
    Fut: Future<Output = std::result::Result<Value, Failure>>,
{
    let mut bytes = Vec::new();
    {
        let mut reader = BufReader::new(&mut stream).take(FRAME_LIMIT as u64 + 1);
        tokio::time::timeout(Duration::from_secs(5), reader.read_until(b'\n', &mut bytes))
            .await??;
    }
    if bytes.is_empty() {
        return Ok(());
    }
    let command = if bytes.len() > FRAME_LIMIT || bytes.last() != Some(&b'\n') {
        Err(Failure::new(
            "invalid_frame",
            "Expected a bounded newline-terminated JSON request",
        ))
    } else {
        match serde_json::from_slice::<Request>(&bytes) {
            Ok(request) if token_matches(token, &request.token) => Ok(request.command),
            Ok(_) => Err(Failure::new("unauthorized", "Invalid bridge token")),
            Err(error) => Err(Failure::new("invalid_request", error.to_string())),
        }
    };
    let command = match command {
        Ok(command) => command,
        Err(error) => return respond(stream, Err(error)).await,
    };
    if let AgentCommand::Subscribe { topics } = command {
        // Hand the short-connection slot back before taking a subscriber slot.
        drop(permit);
        let Ok(_subscriber) = subscribers.try_acquire_owned() else {
            return respond(
                stream,
                Err(Failure::new(
                    "too_many_subscribers",
                    "The bridge already serves the maximum number of event subscribers",
                )),
            )
            .await;
        };
        return stream_events(stream, events, topics, SUBSCRIBER_IDLE_PROBE).await;
    }
    let result = dispatch(command).await;
    respond(stream, result).await
}

async fn respond(
    mut stream: NamedPipeServer,
    result: std::result::Result<Value, Failure>,
) -> io::Result<()> {
    let response = match result {
        Ok(result) => Response::Ok { result },
        Err(error) => Response::Err { error },
    };
    let mut bytes = serde_json::to_vec(&response)?;
    if bytes.len() >= FRAME_LIMIT {
        bytes = serde_json::to_vec(&Response::Err {
            error: Failure::new(
                "response_too_large",
                "Bridge response exceeds the frame limit",
            ),
        })?;
    }
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(5), stream.write_all(&bytes)).await??;
    // Keep the server handle alive until the client has consumed the response.
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut [0])).await;
    Ok(())
}

/// Push newline-delimited events until the client goes away. Every write is bounded, so a
/// stalled consumer is dropped instead of ever slowing the broadcast publisher down.
///
/// `idle_probe` is how long a silent subscriber waits before checking the pipe is still
/// there; tests shorten it so the probe path is exercised without a real timeout.
async fn stream_events(
    mut stream: NamedPipeServer,
    events: &EventBus,
    topics: Vec<EventTopic>,
    idle_probe: Duration,
) -> io::Result<()> {
    let mut receiver = events.subscribe();
    write_event(
        &mut stream,
        &BridgeEvent::Subscribed {
            protocol_version: VERSION,
            topics: topics.clone(),
        },
    )
    .await?;
    loop {
        // `timeout` rather than `select!` keeps this within the enabled tokio features.
        let received = match tokio::time::timeout(idle_probe, receiver.recv()).await {
            Ok(received) => received,
            Err(_) => {
                // The client never sends frames, so a probe is only there to notice a closed
                // pipe. It must never block: a pending read would freeze this subscriber for
                // the whole probe window and delay every event that arrives meanwhile.
                let mut probe = [0u8; 1];
                match stream.try_read(&mut probe) {
                    // The client hung up.
                    Ok(0) => return Ok(()),
                    // Alive with nothing to say: carry on immediately.
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                    // The pipe itself is gone.
                    Err(_) => return Ok(()),
                    // A subscriber is not supposed to write; ignore whatever it sent.
                    Ok(_) => continue,
                }
            }
        };
        match received {
            Ok(event) => {
                let wanted =
                    topics.is_empty() || event.topic().is_some_and(|topic| topics.contains(&topic));
                if wanted {
                    write_event(&mut stream, &event).await?;
                }
            }
            // The subscriber fell behind and lost events. Report it and carry on; the
            // publisher is never blocked by a slow reader.
            Err(RecvError::Lagged(dropped)) => {
                write_event(&mut stream, &BridgeEvent::Lagged { dropped }).await?;
            }
            Err(RecvError::Closed) => return Ok(()),
        }
    }
}

async fn write_event(stream: &mut NamedPipeServer, event: &BridgeEvent) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(event)?;
    bytes.push(b'\n');
    tokio::time::timeout(EVENT_WRITE_TIMEOUT, stream.write_all(&bytes)).await??;
    Ok(())
}

fn token_matches(expected: &str, supplied: &str) -> bool {
    expected.len() == supplied.len()
        && expected
            .bytes()
            .zip(supplied.bytes())
            .fold(0, |bits, (a, b)| bits | (a ^ b))
            == 0
}

fn app_error(error: impl ToString) -> Failure {
    Failure::new("operation_failed", error.to_string())
}

fn inventory(
    db: &Connection,
    layouts: &[(WindowSession, bool)],
    conflict: impl Fn(i64) -> bool,
) -> Result<Vec<Value>> {
    layouts.iter().map(|(layout, shown)| {
        let tabs = layout.tabs.iter().map(|tab| {
            let doc = storage::document_summary(db, tab.doc_id)?;
            Ok(json!({
                "doc_id": tab.doc_id, "name": doc.name, "path": doc.path, "is_draft": doc.is_draft,
                "pending": doc.pending, "read_only": tab.read_only, "doc_version": storage::document_version(db, tab.doc_id)?,
                "active": layout.active_doc == Some(tab.doc_id), "conflict": conflict(tab.doc_id),
            }))
        }).collect::<Result<Vec<_>>>()?;
        Ok(json!({"window_id": layout.id, "kind": layout.kind, "active_doc": layout.active_doc,
            "visible": shown, "parked": layout.id == windows::QUICK && !shown,
            "folder": layout.folder, "tabs": tabs}))
    }).collect()
}

fn status_payload(info: &Manifest, layouts: &[(WindowSession, bool)], windows: &[Value]) -> Value {
    let active = layouts
        .iter()
        .zip(windows)
        .rev()
        .find(|((_, shown), _)| *shown);
    json!({"running": true, "app_version": info.app_version, "mode": info.mode,
        "data_dir": info.data_dir, "active_window": active.map(|(_, window)| &window["window_id"]),
        "active_document": active.and_then(|(_, window)| window["tabs"].as_array())
            .and_then(|tabs| tabs.iter().find(|tab| tab["active"] == true))})
}

fn target_doc(db: &Connection, target: Target, layouts: &[(WindowSession, bool)]) -> Result<i64> {
    let id = match target {
        Target::Doc(id) => Some(storage::document_summary(db, id)?.id),
        Target::Active => layouts
            .iter()
            .rev()
            .find(|(_, shown)| *shown)
            .or_else(|| {
                layouts
                    .iter()
                    .rev()
                    .find(|(layout, _)| layout.kind == windows::session::WindowKind::Editor)
            })
            .and_then(|(layout, _)| layout.active_doc),
        Target::Quick => layouts
            .iter()
            .find(|(layout, _)| layout.id == windows::QUICK)
            .and_then(|(layout, _)| layout.active_doc),
        Target::Path(path) => {
            let path = dunce::canonicalize(&path).or_else(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    std::path::absolute(path)
                } else {
                    Err(error)
                }
            })?;
            db.query_row(
                "SELECT id FROM documents WHERE path=?1 COLLATE NOCASE",
                [path.to_string_lossy()],
                |row| row.get(0),
            )
            .optional()?
        }
    };
    id.ok_or_else(|| "No document matches the selector".into())
}

fn read_body(library: &Library, db: &Connection, id: i64) -> Result<Value> {
    let doc = library.document(db, id)?;
    if doc.body.len() > BODY_LIMIT {
        return Err("Document exceeds the 4 MiB agent body limit".into());
    }
    Ok(json!({
        "doc_id": id, "doc_version": doc.doc_version, "name": doc.summary.name, "path": doc.summary.path,
        "is_draft": doc.summary.is_draft, "pending": doc.summary.pending, "encoding": doc.summary.encoding,
        "place": doc.place, "line_count": doc.body.bytes().filter(|&byte| byte == b'\n').count() + 1,
        "char_count": doc.body.chars().count(), "body": doc.body,
    }))
}

fn normalize_body(body: String) -> std::result::Result<String, Failure> {
    if body.len() > BODY_LIMIT || body.contains('\0') {
        return Err(Failure::new(
            "invalid_body",
            "Expected at most 4 MiB of text without NUL characters",
        ));
    }
    Ok(body.replace("\r\n", "\n").replace('\r', "\n"))
}

fn write_body(
    db: &mut Connection,
    id: i64,
    base: u64,
    body: &str,
) -> Result<std::result::Result<u64, Failure>> {
    let current = storage::document_version(db, id)?;
    if current != base {
        return Ok(Err(Failure::version_conflict(current, base)));
    }
    let tx = db.transaction()?;
    archive::checkpoint(&tx, id, true)?;
    storage::replace_content(&tx, id, body)?;
    let version = storage::advance_version(&tx, id, false)?;
    storage::hold_agent_write(&tx, id)?;
    tx.commit()?;
    Ok(Ok(version))
}

async fn resolve_target(app: &AppHandle, target: Target) -> std::result::Result<i64, Failure> {
    commands::with_library(app.clone(), move |app, _, Session { db, tracked }| {
        if matches!(target, Target::Path(_)) {
            tracked.resolve_all(db)?;
        }
        target_doc(db, target, &windows::agent_windows(app, db)?)
    })
    .await
    .map_err(|error| Failure::new("document_not_found", error))
}

async fn dispatch(
    app: &AppHandle,
    manifest: &Manifest,
    command: AgentCommand,
) -> std::result::Result<Value, Failure> {
    match command {
        // Handled during the connection upgrade, never through the request/response path.
        AgentCommand::Subscribe { .. } => Err(Failure::new(
            "invalid_request",
            "Subscribe must be the first frame of its own connection",
        )),
        AgentCommand::SetStatus {
            source,
            text,
            ttl_secs,
        } => {
            let slots = app.state::<StatusSlots>();
            let items = slots.set(app, &source, text.as_deref(), ttl_secs)?;
            Ok(json!({ "slots": items }))
        }
        AgentCommand::Status | AgentCommand::List => {
            let status = matches!(command, AgentCommand::Status);
            let info = manifest.clone();
            commands::with_library(app.clone(), move |app, _, Session { db, .. }| {
                let layouts = windows::agent_windows(app, db)?;
                let watches = app.state::<DocumentWatch>();
                let windows = inventory(db, &layouts, |id| watches.conflict(id).is_some())?;
                Ok(if status {
                    status_payload(&info, &layouts, &windows)
                } else {
                    json!({"windows": windows})
                })
            })
            .await
            .map_err(app_error)
        }
        AgentCommand::Read { target } => {
            let id = resolve_target(app, target).await?;
            let _guard = lifecycle::flush_document(app, id)
                .await
                .map_err(app_error)?;
            commands::with_library(app.clone(), move |_, library, Session { db, .. }| {
                read_body(library, db, id)
            })
            .await
            .map_err(app_error)
        }
        AgentCommand::Open {
            paths,
            line,
            new_window,
            read_only,
            create,
        } => {
            if paths.is_empty() || paths.len() > 64 || line == Some(0) {
                return Err(Failure::new(
                    "invalid_request",
                    "Expected 1–64 paths and a positive line number",
                ));
            }
            let opened = windows::open_paths(
                app,
                paths,
                windows::OpenOptions {
                    new_window,
                    read_only,
                    create,
                    line,
                },
            )
            .await
            .map_err(app_error)?;
            let window_id = &opened.last().expect("at least one path").window_id;
            let doc_ids: Vec<_> = opened.iter().filter_map(|entry| entry.doc_id).collect();
            Ok(json!({"window_id": window_id, "doc_ids": doc_ids, "opened": opened}))
        }
        AgentCommand::Draft {
            quick,
            new_window,
            body,
        } => {
            if quick && new_window {
                return Err(Failure::new(
                    "invalid_request",
                    "Use either quick capture or a new window",
                ));
            }
            let body = normalize_body(body)?;
            let (doc_id, window_id) = windows::on_main(app, move |app| {
                windows::agent_draft(app, quick, new_window, &body)
            })
            .await
            .map_err(app_error)?;
            Ok(json!({"doc_id": doc_id, "doc_version": 0, "window_id": window_id}))
        }
        AgentCommand::Write {
            target,
            base_version,
            body,
            publish,
        } => {
            if matches!(target, Target::Path(_)) {
                return Err(Failure::new(
                    "invalid_request",
                    "Write requires an active, quick or document ID target",
                ));
            }
            let body = normalize_body(body)?;
            let id = resolve_target(app, target).await?;
            let _guard = lifecycle::flush_document(app, id)
                .await
                .map_err(app_error)?;
            commands::with_library(app.clone(), move |app, _, Session { db, tracked }| {
                let (tabs, all_read_only): (u32, bool) = db.query_row(
                    "SELECT count(*),coalesce(min(read_only),0) FROM window_tabs WHERE doc_id=?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                if tabs != 0 && all_read_only {
                    return Ok(Err(Failure::new(
                        "read_only",
                        "The document is open read-only",
                    )));
                }
                let version = match write_body(db, id, base_version, &body)? {
                    Ok(version) => version,
                    Err(conflict) => return Ok(Err(conflict)),
                };
                commands::emit_document_reload(app, db, id, version)?;
                let mut summary = storage::document_summary(db, id)?;
                let mut published = false;
                if publish && summary.path.is_some() {
                    summary = commands::publish_with_events(app, db, tracked, id, None, false)?;
                    published = !summary.pending;
                }
                Ok(Ok(json!({"doc_id": id, "doc_version": version,
                    "pending": summary.pending, "published": published})))
            })
            .await
            .map_err(app_error)?
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::session::{self, WindowKind};
    use std::io::{BufRead, Write};
    use tokio::runtime::Builder;

    fn request(manifest: &Manifest, token: &str, command: AgentCommand) -> Result<Response> {
        let mut pipe = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&manifest.pipe)?;
        serde_json::to_writer(
            &mut pipe,
            &Request {
                token: token.to_owned(),
                command,
            },
        )?;
        pipe.write_all(b"\n")?;
        let mut line = Vec::new();
        std::io::BufReader::new(pipe).read_until(b'\n', &mut line)?;
        Ok(serde_json::from_slice(&line)?)
    }

    fn ok(response: Response) -> Value {
        match response {
            Response::Ok { result } => result,
            Response::Err { error } => panic!("unexpected response: {error:?}"),
        }
    }

    #[test]
    fn agent_version_and_pending_body_survive_restart() -> Result<()> {
        let root = tempfile::tempdir()?;
        let library = Library::open(root.path(), root.path(), false)?;
        let id = library.access(|Session { db, .. }| {
            let id = storage::insert_scratch(db)?;
            assert_eq!(write_body(db, id, 0, "agent")?.expect("write version"), 1);
            Ok(id)
        })?;
        drop(library);
        let library = Library::open(root.path(), root.path(), false)?;
        library.access(|Session { db, .. }| {
            let stale = write_body(db, id, 0, "stale")?.expect_err("stale version");
            assert_eq!(stale.current_version, Some(1));
            assert!(storage::agent_write_held(db, id)?);
            assert_eq!(read_body(&library, db, id)?["body"], "agent");
            Ok(())
        })
    }

    #[test]
    fn local_pipe_authentication_and_document_exchange() -> Result<()> {
        let root = tempfile::tempdir()?;
        let directory = dunce::canonicalize(root.path())?;
        let library = Arc::new(Library::open(&directory, &directory, false)?);
        let manifest = Manifest {
            protocol_version: VERSION,
            app_version: "test".into(),
            pid: std::process::id(),
            mode: "workspace".into(),
            data_dir: directory.clone(),
            pipe: pipe_name(&directory),
            token: new_token()?,
        };
        let runtime = Builder::new_current_thread().enable_all().build()?;
        runtime.block_on(async {
            let server = listener(&manifest.pipe, true)?;
            let info = manifest.clone();
            let handle = tokio::spawn(serve(info.pipe.clone(), info.token.clone(), server, EventBus::new(), move |command| {
                let library = library.clone();
                let info = info.clone();
                async move {
                    let mut conflict = None;
                    let result = library.access(|Session { db, .. }| {
                        let layouts = session::list(db)?.into_iter().map(|layout| (layout, true)).collect::<Vec<_>>();
                        match command {
                            AgentCommand::Status => Ok(status_payload(&info, &layouts, &inventory(db, &layouts, |_| false)?)),
                            AgentCommand::List => Ok(json!({"windows": inventory(db, &layouts, |_| false)?})),
                            AgentCommand::Draft { body, .. } => {
                                let tx = db.transaction()?;
                                let id = storage::insert_scratch_with_body(&tx, &body)?;
                                let mut layout = WindowSession::new("editor-1".into(), WindowKind::Editor);
                                layout.insert_tab(session::WindowTab::new(id, false), 0);
                                session::save(&tx, &mut layout)?;
                                tx.commit()?;
                                Ok(json!({"doc_id": id}))
                            }
                            AgentCommand::Read { target } => read_body(&library, db, target_doc(db, target, &layouts)?),
                            AgentCommand::Write { target, base_version, body, .. } => {
                                let id = target_doc(db, target, &layouts)?;
                                match write_body(db, id, base_version, &body)? {
                                    Ok(version) => Ok(json!({"doc_version": version, "snapshot": archive::read(db, id, 1)?})),
                                    Err(error) => { conflict = Some(error); Ok(Value::Null) }
                                }
                            }
                            AgentCommand::Open { .. } => Err("Opening a native window requires the GUI".into()),
                            AgentCommand::Subscribe { .. } => Err("Subscribe is handled during the upgrade".into()),
                            AgentCommand::SetStatus { .. } => Err("Status slots need a live AppHandle".into()),
                        }
                    });
                    if let Some(error) = conflict { return Err(error); }
                    result.map_err(app_error)
                }
            }));
            let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
                let token = &manifest.token;
                let invalid = request(&manifest, "invalid", AgentCommand::Status)?;
                assert!(matches!(invalid, Response::Err { error } if error.error == "unauthorized"));
                assert_eq!(ok(request(&manifest, token, AgentCommand::Status)?)["running"], true);
                let id = ok(request(&manifest, token, AgentCommand::Draft {
                    quick: false, new_window: false, body: "原稿".into(),
                })?)["doc_id"].as_i64().expect("draft ID");
                let list = ok(request(&manifest, token, AgentCommand::List)?);
                assert_eq!(list["windows"][0]["tabs"][0]["doc_id"], id);
                assert_eq!(ok(request(&manifest, token, AgentCommand::Read { target: Target::Active })?)["body"], "原稿");
                let write = |base_version| request(&manifest, token, AgentCommand::Write {
                    target: Target::Doc(id), base_version, body: "updated".into(), publish: false,
                });
                let result = ok(write(0)?);
                assert_eq!(result["doc_version"], 1);
                assert_eq!(result["snapshot"], "原稿");
                assert!(matches!(write(0)?, Response::Err { error } if error.error == "version_conflict"
                    && error.current_version == Some(1) && error.base_version == Some(0)));
                assert_eq!(ok(request(&manifest, token, AgentCommand::Read { target: Target::Doc(id) })?)["body"], "updated");
                Ok(())
            }).await?;
            handle.abort();
            workflow
        })
    }

    /// Open a raw subscriber connection and send the handshake frame.
    fn subscribe(manifest: &Manifest, token: &str, topics: Vec<EventTopic>) -> Result<fs::File> {
        let mut pipe = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&manifest.pipe)?;
        serde_json::to_writer(
            &mut pipe,
            &Request {
                token: token.to_owned(),
                command: AgentCommand::Subscribe { topics },
            },
        )?;
        pipe.write_all(b"\n")?;
        pipe.flush()?;
        Ok(pipe)
    }

    fn next_frame(pipe: &mut fs::File) -> Result<BridgeEvent> {
        let mut line = Vec::new();
        std::io::BufReader::new(pipe).read_until(b'\n', &mut line)?;
        Ok(serde_json::from_slice(&line)?)
    }

    /// Spin up a bridge whose short-connection path only serves status slots.
    fn status_bridge(directory: &Path) -> Result<(Manifest, Arc<StatusSlots>)> {
        let manifest = Manifest {
            protocol_version: VERSION,
            app_version: "test".into(),
            pid: std::process::id(),
            mode: "workspace".into(),
            data_dir: directory.to_path_buf(),
            pipe: pipe_name(directory),
            token: new_token()?,
        };
        Ok((manifest, Arc::new(StatusSlots::new())))
    }

    #[test]
    fn subscription_requires_the_bridge_token() -> Result<()> {
        let root = tempfile::tempdir()?;
        let directory = dunce::canonicalize(root.path())?;
        let (manifest, _) = status_bridge(&directory)?;
        let runtime = Builder::new_current_thread().enable_all().build()?;
        runtime.block_on(async {
            let server = listener(&manifest.pipe, true)?;
            let info = manifest.clone();
            let handle = tokio::spawn(serve(
                info.pipe.clone(),
                info.token.clone(),
                server,
                EventBus::new(),
                move |_| async { Err(Failure::new("unused", "unused")) },
            ));
            let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
                let mut pipe = subscribe(&manifest, "wrong-token", Vec::new())?;
                let mut line = Vec::new();
                std::io::BufReader::new(&mut pipe).read_until(b'\n', &mut line)?;
                let response: Response = serde_json::from_slice(&line)?;
                // An unauthenticated subscribe must never be upgraded to a stream.
                assert!(
                    matches!(response, Response::Err { error } if error.error == "unauthorized")
                );
                Ok(())
            })
            .await?;
            handle.abort();
            workflow
        })
    }

    #[test]
    fn subscribers_receive_the_handshake_then_live_activity_events() -> Result<()> {
        let root = tempfile::tempdir()?;
        let directory = dunce::canonicalize(root.path())?;
        let (manifest, _) = status_bridge(&directory)?;
        let events = EventBus::new();
        let runtime = Builder::new_current_thread().enable_all().build()?;
        runtime.block_on(async {
            let server = listener(&manifest.pipe, true)?;
            let info = manifest.clone();
            let bus = events.clone();
            let handle = tokio::spawn(serve(
                info.pipe.clone(),
                info.token.clone(),
                server,
                bus,
                move |_| async { Err(Failure::new("unused", "unused")) },
            ));
            let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
                let mut pipe = subscribe(&manifest, &manifest.token, Vec::new())?;
                assert_eq!(
                    next_frame(&mut pipe)?,
                    BridgeEvent::Subscribed {
                        protocol_version: VERSION,
                        topics: Vec::new(),
                    }
                );
                // The editor publishes while the client is blocked reading the pipe.
                let activity = BridgeEvent::Activity {
                    ts_ms: 1,
                    window_id: "editor-1".into(),
                    doc_id: 7,
                    inserted_chars: 12,
                    deleted_utf16: 3,
                    doc_version: 4,
                };
                events.emit(activity.clone());
                assert_eq!(next_frame(&mut pipe)?, activity);
                events.emit(BridgeEvent::DocumentSaved {
                    ts_ms: 2,
                    doc_id: 7,
                    is_draft: false,
                    pending: false,
                });
                assert!(matches!(
                    next_frame(&mut pipe)?,
                    BridgeEvent::DocumentSaved { doc_id: 7, .. }
                ));
                Ok(())
            })
            .await?;
            handle.abort();
            workflow
        })
    }

    #[test]
    fn topic_filters_drop_events_outside_the_subscription() -> Result<()> {
        let root = tempfile::tempdir()?;
        let directory = dunce::canonicalize(root.path())?;
        let (manifest, _) = status_bridge(&directory)?;
        let events = EventBus::new();
        let runtime = Builder::new_current_thread().enable_all().build()?;
        runtime.block_on(async {
            let server = listener(&manifest.pipe, true)?;
            let info = manifest.clone();
            let bus = events.clone();
            let handle = tokio::spawn(serve(
                info.pipe.clone(),
                info.token.clone(),
                server,
                bus,
                move |_| async { Err(Failure::new("unused", "unused")) },
            ));
            let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
                let mut pipe = subscribe(&manifest, &manifest.token, vec![EventTopic::Document])?;
                assert_eq!(
                    next_frame(&mut pipe)?,
                    BridgeEvent::Subscribed {
                        protocol_version: VERSION,
                        topics: vec![EventTopic::Document],
                    }
                );
                // Emitted first, but filtered out, so it must never reach the client.
                events.emit(BridgeEvent::Activity {
                    ts_ms: 1,
                    window_id: "editor-1".into(),
                    doc_id: 7,
                    inserted_chars: 1,
                    deleted_utf16: 0,
                    doc_version: 1,
                });
                events.emit(BridgeEvent::DocumentFocus {
                    ts_ms: 2,
                    window_id: "editor-1".into(),
                    doc_id: Some(7),
                });
                assert!(matches!(
                    next_frame(&mut pipe)?,
                    BridgeEvent::DocumentFocus {
                        doc_id: Some(7),
                        ..
                    }
                ));
                Ok(())
            })
            .await?;
            handle.abort();
            workflow
        })
    }

    #[test]
    fn status_slots_round_trip_through_the_rpc_path() -> Result<()> {
        let root = tempfile::tempdir()?;
        let directory = dunce::canonicalize(root.path())?;
        let (manifest, slots) = status_bridge(&directory)?;
        let runtime = Builder::new_current_thread().enable_all().build()?;
        runtime.block_on(async {
            let server = listener(&manifest.pipe, true)?;
            let info = manifest.clone();
            let handle = tokio::spawn(serve(
                info.pipe.clone(),
                info.token.clone(),
                server,
                EventBus::new(),
                move |command| {
                    let slots = slots.clone();
                    async move {
                        match command {
                            AgentCommand::SetStatus {
                                source,
                                text,
                                ttl_secs,
                            } => {
                                let items = slots.apply(&source, text.as_deref(), ttl_secs)?;
                                Ok(json!({ "slots": items }))
                            }
                            _ => Err(Failure::new("unused", "unused")),
                        }
                    }
                },
            ));
            let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
                let token = &manifest.token;
                let set =
                    |source: &str, text: Option<&str>, ttl_secs: Option<u64>| -> Result<Value> {
                        Ok(ok(request(
                            &manifest,
                            token,
                            AgentCommand::SetStatus {
                                source: source.to_owned(),
                                text: text.map(str::to_owned),
                                ttl_secs,
                            },
                        )?))
                    };
                let written = set("typing-speed", Some("今日 2,450 字 · 68 字/分"), Some(15))?;
                assert_eq!(written["slots"][0]["source"], "typing-speed");
                assert_eq!(written["slots"][0]["text"], "今日 2,450 字 · 68 字/分");
                // A second source appears alongside the first.
                let both = set("pomodoro", Some("🍅 24:59"), None)?;
                assert_eq!(both["slots"].as_array().expect("slots").len(), 2);
                // An invalid source is refused with a clear error.
                assert!(matches!(
                    request(&manifest, token, AgentCommand::SetStatus {
                        source: "Bad Source".into(), text: Some("x".into()), ttl_secs: None,
                    })?,
                    Response::Err { error } if error.error == "invalid_request"
                ));
                // Clearing removes only the named slot.
                let cleared = set("typing-speed", None, None)?;
                assert_eq!(cleared["slots"].as_array().expect("slots").len(), 1);
                assert_eq!(cleared["slots"][0]["source"], "pomodoro");
                // An empty string clears just like an absent one.
                assert!(set("pomodoro", Some(""), None)?["slots"]
                    .as_array()
                    .expect("slots")
                    .is_empty());
                Ok(())
            })
            .await?;
            handle.abort();
            workflow
        })
    }

    /// A quiet subscriber must be probed with `try_read`, never with a blocking read: the old
    /// probe parked the stream for the whole timeout, so an event published right after an
    /// idle period could not reach the client until the read gave up.
    #[test]
    fn an_idle_subscriber_is_probed_without_blocking_and_still_gets_status_changes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let directory = dunce::canonicalize(root.path())?;
        let pipe = pipe_name(&directory);
        let events = EventBus::new();
        let runtime = Builder::new_current_thread().enable_all().build()?;
        runtime.block_on(async {
            let server = listener(&pipe, true)?;
            let bus = events.clone();
            let handle = tokio::spawn(async move {
                server.connect().await?;
                // Short enough that many probe rounds elapse during the test.
                stream_events(
                    server,
                    &bus,
                    vec![EventTopic::Status],
                    Duration::from_millis(20),
                )
                .await
            });
            let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
                let client = fs::OpenOptions::new().read(true).write(true).open(&pipe)?;
                let mut reader = std::io::BufReader::new(client);
                let mut next = || -> Result<BridgeEvent> {
                    let mut line = Vec::new();
                    reader.read_until(b'\n', &mut line)?;
                    Ok(serde_json::from_slice(&line)?)
                };
                assert_eq!(
                    next()?,
                    BridgeEvent::Subscribed {
                        protocol_version: VERSION,
                        topics: vec![EventTopic::Status],
                    }
                );
                // Many probe rounds pass with no input. A blocking probe would still be
                // sitting in its read here, and the event below would never arrive in time.
                std::thread::sleep(Duration::from_millis(250));
                let changed = BridgeEvent::StatusChanged {
                    ts_ms: 5,
                    slots: vec![quany_protocol::StatusSlot {
                        source: "typing-speed".into(),
                        text: "今日 2,450 字 · 68 字/分".into(),
                    }],
                };
                events.emit(changed.clone());
                assert_eq!(next()?, changed);
                // `status` really selects something now, and it still excludes other topics.
                events.emit(BridgeEvent::Activity {
                    ts_ms: 6,
                    window_id: "editor-1".into(),
                    doc_id: 7,
                    inserted_chars: 1,
                    deleted_utf16: 0,
                    doc_version: 1,
                });
                let cleared = BridgeEvent::StatusChanged {
                    ts_ms: 7,
                    slots: Vec::new(),
                };
                events.emit(cleared.clone());
                assert_eq!(next()?, cleared);
                Ok(())
            })
            .await?;
            handle.abort();
            workflow
        })
    }
}
