use crate::{
    archive, commands,
    document_watch::DocumentWatch,
    files::Result,
    runtime::RuntimeProfile,
    storage::{self, Library, Session},
    windows::{self, lifecycle, session::WindowSession},
};
use quany_protocol::{
    AgentCommand, Failure, Manifest, Request, Response, Target, BODY_LIMIT, FRAME_LIMIT, MANIFEST,
    PIPE_PREFIX, VERSION,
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
    sync::Semaphore,
};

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
        tauri::async_runtime::spawn(async move {
            if let Err(error) = serve(pipe, token, first, move |command| {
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
    dispatch: F,
) -> io::Result<()>
where
    F: Fn(AgentCommand) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = std::result::Result<Value, Failure>> + Send + 'static,
{
    let connections = Arc::new(Semaphore::new(8));
    loop {
        server.connect().await?;
        let connected = server;
        server = listener(&pipe, false)?;
        let Ok(permit) = connections.clone().try_acquire_owned() else {
            continue;
        };
        let dispatch = dispatch.clone();
        let token = token.clone();
        tauri::async_runtime::spawn(async move {
            let _permit = permit;
            let _ = exchange(connected, &token, dispatch).await;
        });
    }
}

async fn exchange<F, Fut>(mut stream: NamedPipeServer, token: &str, dispatch: F) -> io::Result<()>
where
    F: FnOnce(AgentCommand) -> Fut,
    Fut: Future<Output = std::result::Result<Value, Failure>>,
{
    let mut bytes = Vec::new();
    let mut reader = BufReader::new(&mut stream).take(FRAME_LIMIT as u64 + 1);
    tokio::time::timeout(Duration::from_secs(5), reader.read_until(b'\n', &mut bytes)).await??;
    if bytes.is_empty() {
        return Ok(());
    }
    let result = if bytes.len() > FRAME_LIMIT || bytes.last() != Some(&b'\n') {
        Err(Failure::new(
            "invalid_frame",
            "Expected a bounded newline-terminated JSON request",
        ))
    } else {
        match serde_json::from_slice::<Request>(&bytes) {
            Ok(request) if token_matches(token, &request.token) => dispatch(request.command).await,
            Ok(_) => Err(Failure::new("unauthorized", "Invalid bridge token")),
            Err(error) => Err(Failure::new("invalid_request", error.to_string())),
        }
    };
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
            let handle = tokio::spawn(serve(info.pipe.clone(), info.token.clone(), server, move |command| {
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
                                layout.insert_tab(session::WindowTab { doc_id: id, read_only: false, layer_id: None }, 0);
                                session::save(&tx, &layout)?;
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
}
