use crate::{
    archive, chunks, commands,
    commands::{ChangeOrigin, PatchEvent},
    document_watch::DocumentWatch,
    events::{EventBus, StatusSlots},
    files::Result,
    runtime::RuntimeProfile,
    storage::{self, Library, Session},
    windows::{self, lifecycle, session::WindowSession},
};
use quany_protocol::{
    AgentCommand, BridgeEvent, EventTopic, Failure, Manifest, PatchEdit, Request, Response, Target,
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

fn invalid_request(message: impl Into<String>) -> Failure {
    Failure::new("invalid_request", message)
}

/// The same slug rule the status bar slots enforce, so an agent name can never smuggle markup or
/// a control character into the review pill.
fn checked_source(source: Option<String>) -> std::result::Result<Option<String>, Failure> {
    match source {
        Some(source) if !crate::events::valid_source(&source) => Err(invalid_request(
            "A source must match ^[a-z0-9][a-z0-9_-]{0,31}$",
        )),
        source => Ok(source),
    }
}

/// A document stays writable as long as at least one of its open viewports is editable.
fn writable(db: &Connection, id: i64) -> Result<bool> {
    let (tabs, all_read_only): (u32, bool) = db.query_row(
        "SELECT count(*),coalesce(min(read_only),0) FROM window_tabs WHERE doc_id=?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(tabs == 0 || !all_read_only)
}

/// The result of one committed agent write.
#[derive(Debug)]
struct WriteOutcome {
    doc_version: u64,
    /// Snapshot holding the body exactly as it stood before the write.
    snapshot_seq: Option<i64>,
}

/// The result of one committed agent patch, including the concrete UTF-16 edits it applied.
#[derive(Debug)]
struct PatchedOutcome {
    doc_version: u64,
    snapshot_seq: Option<i64>,
    edits: Vec<chunks::Edit>,
}

fn write_body(
    db: &mut Connection,
    id: i64,
    base: u64,
    body: &str,
) -> Result<std::result::Result<WriteOutcome, Failure>> {
    let current = storage::document_version(db, id)?;
    if current != base {
        return Ok(Err(Failure::version_conflict(current, base)));
    }
    let tx = db.transaction()?;
    archive::checkpoint(&tx, id, true)?;
    let snapshot_seq = archive::latest_seq(&tx, id)?;
    storage::replace_content(&tx, id, body)?;
    let doc_version = storage::advance_version(&tx, id, false)?;
    storage::hold_agent_write(&tx, id)?;
    tx.commit()?;
    Ok(Ok(WriteOutcome {
        doc_version,
        snapshot_seq,
    }))
}

/// One patch may carry at most this many discrete edits.
const MAX_PATCH_EDITS: usize = 256;

/// UTF-16 offsets of every line start, so 1-based line numbers can be converted without touching
/// the body more than once.
struct LineIndex {
    /// `starts[n - 1]` is where 1-based line `n` begins.
    starts: Vec<usize>,
    /// Length of the whole document in UTF-16 code units.
    total: usize,
}

impl LineIndex {
    fn new(text: &str) -> Self {
        let mut starts = vec![0];
        let mut units = 0;
        for ch in text.chars() {
            units += ch.len_utf16();
            if ch == '\n' {
                starts.push(units);
            }
        }
        Self {
            starts,
            total: units,
        }
    }

    /// Number of lines, counting the empty line after a trailing `\n`.
    fn count(&self) -> usize {
        self.starts.len()
    }

    /// First offset of a line; `count() + 1` addresses EOF, where a new line may be appended.
    fn start(&self, line: usize) -> usize {
        if line > self.starts.len() {
            self.total
        } else {
            self.starts[line - 1]
        }
    }

    /// Offset just past the last character of a line, never including its `\n`.
    fn end(&self, line: usize) -> usize {
        if line < self.starts.len() {
            self.starts[line] - 1
        } else {
            self.total
        }
    }
}

/// Byte offset of a UTF-16 position, or `None` when it would split a surrogate pair.
fn byte_offset(text: &str, units: usize) -> Option<usize> {
    let mut at = 0;
    for (byte, ch) in text.char_indices() {
        if at == units {
            return Some(byte);
        }
        at += ch.len_utf16();
        if at > units {
            return None;
        }
    }
    (at == units).then_some(text.len())
}

/// Reject NUL and fold every line ending into `\n`, exactly like a full-body write does.
fn patch_text(text: &str) -> std::result::Result<String, Failure> {
    if text.contains('\0') {
        return Err(invalid_request(
            "Patch text must not contain NUL characters",
        ));
    }
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn normalize_edit(edit: PatchEdit) -> std::result::Result<PatchEdit, Failure> {
    Ok(match edit {
        PatchEdit::Lines {
            start_line,
            end_line,
            insert,
        } => PatchEdit::Lines {
            start_line,
            end_line,
            insert: match insert {
                Some(text) => Some(patch_text(&text)?),
                None => None,
            },
        },
        PatchEdit::Range { from, to, insert } => PatchEdit::Range {
            from,
            to,
            insert: patch_text(&insert)?,
        },
    })
}

/// Fold every payload before planning, so offsets are computed against the text that is stored.
fn normalize_edits(edits: &[PatchEdit]) -> std::result::Result<Vec<PatchEdit>, Failure> {
    edits.iter().cloned().map(normalize_edit).collect()
}

fn plan_lines(
    text: &str,
    index: &LineIndex,
    start_line: usize,
    end_line: usize,
    insert: Option<&str>,
) -> std::result::Result<chunks::Edit, Failure> {
    let count = index.count();
    if start_line == 0 || start_line > count + 1 || end_line < start_line - 1 || end_line > count {
        return Err(invalid_request(format!(
            "Line range {start_line}..={end_line} is outside 1..={count}"
        )));
    }
    if end_line == start_line - 1 {
        let insert = insert
            .ok_or_else(|| invalid_request("Inserting before a line requires an insert string"))?;
        if text.is_empty() {
            // Nothing to separate from: an insert into an empty document is simply its body.
            return Ok(chunks::Edit {
                from: 0,
                to: 0,
                insert: insert.to_owned(),
            });
        }
        if start_line == count + 1 {
            // Appending adds a new line after the current last one.
            return Ok(chunks::Edit {
                from: index.total,
                to: index.total,
                insert: format!("\n{insert}"),
            });
        }
        // Inserting before an existing line keeps that line's text and shifts it down.
        let at = index.start(start_line);
        return Ok(chunks::Edit {
            from: at,
            to: at,
            insert: format!("{insert}\n"),
        });
    }
    match insert {
        Some(insert) => Ok(chunks::Edit {
            from: index.start(start_line),
            to: index.end(end_line),
            insert: insert.to_owned(),
        }),
        // Deleting every line takes the whole body, including any separator left at the end.
        None if start_line == 1 && end_line == count => Ok(chunks::Edit {
            from: 0,
            to: index.total,
            insert: String::new(),
        }),
        // Deleting the tail swallows the separator that used to open the first deleted line.
        None if end_line == count => Ok(chunks::Edit {
            from: index.start(start_line) - 1,
            to: index.total,
            insert: String::new(),
        }),
        // Deleting lines in the middle or at the head swallows the separator after them.
        None => Ok(chunks::Edit {
            from: index.start(start_line),
            to: index.start(end_line + 1),
            insert: String::new(),
        }),
    }
}

fn plan_range(
    text: &str,
    total: usize,
    from: usize,
    to: usize,
    insert: &str,
) -> std::result::Result<chunks::Edit, Failure> {
    if from > to || to > total {
        return Err(invalid_request(format!(
            "Range {from}..{to} is outside 0..{total}"
        )));
    }
    if byte_offset(text, from).is_none() || byte_offset(text, to).is_none() {
        return Err(invalid_request(
            "Range endpoints must not split a surrogate pair",
        ));
    }
    Ok(chunks::Edit {
        from,
        to,
        insert: insert.to_owned(),
    })
}

/// Convert a batch of line/offset edits into sorted, disjoint UTF-16 edits against `text`.
fn plan_patch(text: &str, edits: &[PatchEdit]) -> std::result::Result<Vec<chunks::Edit>, Failure> {
    if edits.is_empty() || edits.len() > MAX_PATCH_EDITS {
        return Err(invalid_request(format!(
            "A patch carries between 1 and {MAX_PATCH_EDITS} edits"
        )));
    }
    let index = LineIndex::new(text);
    let mut planned = Vec::with_capacity(edits.len());
    for edit in edits {
        planned.push(match edit {
            PatchEdit::Lines {
                start_line,
                end_line,
                insert,
            } => plan_lines(text, &index, *start_line, *end_line, insert.as_deref())?,
            PatchEdit::Range { from, to, insert } => {
                plan_range(text, index.total, *from, *to, insert)?
            }
        });
    }
    planned.sort_by(|a, b| a.from.cmp(&b.from).then(a.to.cmp(&b.to)));
    for pair in planned.windows(2) {
        let (previous, next) = (&pair[0], &pair[1]);
        if previous.to > next.from || (previous.from == next.from && previous.to == next.to) {
            return Err(invalid_request(
                "Patch edits overlap or insert twice at the same offset",
            ));
        }
    }
    let mut bytes = text.len();
    for edit in &planned {
        let from = byte_offset(text, edit.from)
            .ok_or_else(|| invalid_request("Range endpoints must not split a surrogate pair"))?;
        let to = byte_offset(text, edit.to)
            .ok_or_else(|| invalid_request("Range endpoints must not split a surrogate pair"))?;
        bytes = bytes.saturating_sub(to - from) + edit.insert.len();
    }
    if bytes > BODY_LIMIT {
        return Err(invalid_request(
            "The patched document would exceed the 4 MiB agent body limit",
        ));
    }
    Ok(planned)
}

/// Apply one incremental patch, snapshotted exactly like a full-body write.
fn patch_body(
    db: &mut Connection,
    id: i64,
    base: u64,
    edits: &[PatchEdit],
) -> Result<std::result::Result<PatchedOutcome, Failure>> {
    let current = storage::document_version(db, id)?;
    if current != base {
        return Ok(Err(Failure::version_conflict(current, base)));
    }
    let text = chunks::read_body(db, id)?;
    let normalized = match normalize_edits(edits) {
        Ok(normalized) => normalized,
        Err(failure) => return Ok(Err(failure)),
    };
    let planned = match plan_patch(&text, &normalized) {
        Ok(planned) => planned,
        Err(failure) => return Ok(Err(failure)),
    };
    let length = text.encode_utf16().count();
    let tx = db.transaction()?;
    archive::checkpoint(&tx, id, true)?;
    let snapshot_seq = archive::latest_seq(&tx, id)?;
    chunks::apply(&tx, id, length, &planned)?;
    // A chunk patch leaves `documents` untouched, so both the recovery state and the pending flag
    // must be set here; `replace_content` does the same for a full-body write.
    tx.execute(
        "UPDATE documents SET pending=1, modified=unixepoch() WHERE id=?1",
        [id],
    )?;
    // Any earlier stage receipt described a body that no longer exists.
    tx.execute("DELETE FROM stage_receipts WHERE doc_id=?1", [id])?;
    let doc_version = storage::advance_version(&tx, id, false)?;
    storage::hold_agent_write(&tx, id)?;
    tx.commit()?;
    Ok(Ok(PatchedOutcome {
        doc_version,
        snapshot_seq,
        edits: planned,
    }))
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
            source,
        } => {
            if matches!(target, Target::Path(_)) {
                return Err(Failure::new(
                    "invalid_request",
                    "Write requires an active, quick or document ID target",
                ));
            }
            let source = checked_source(source)?;
            let body = normalize_body(body)?;
            let id = resolve_target(app, target).await?;
            let _guard = lifecycle::flush_document(app, id)
                .await
                .map_err(app_error)?;
            commands::with_library(app.clone(), move |app, _, Session { db, tracked }| {
                if !writable(db, id)? {
                    return Ok(Err(Failure::new(
                        "read_only",
                        "The document is open read-only",
                    )));
                }
                let outcome = match write_body(db, id, base_version, &body)? {
                    Ok(outcome) => outcome,
                    Err(conflict) => return Ok(Err(conflict)),
                };
                commands::emit_document_reloaded(
                    app,
                    db,
                    id,
                    outcome.doc_version,
                    ChangeOrigin::Agent,
                    source,
                    outcome.snapshot_seq,
                )?;
                let mut summary = storage::document_summary(db, id)?;
                let mut published = false;
                if publish && summary.path.is_some() {
                    summary = commands::publish_with_events(app, db, tracked, id, None, false)?;
                    published = !summary.pending;
                }
                Ok(Ok(json!({"doc_id": id, "doc_version": outcome.doc_version,
                    "snapshot_seq": outcome.snapshot_seq,
                    "pending": summary.pending, "published": published})))
            })
            .await
            .map_err(app_error)?
        }
        AgentCommand::Patch {
            target,
            base_version,
            edits,
            publish,
            source,
        } => {
            if matches!(target, Target::Path(_)) {
                return Err(Failure::new(
                    "invalid_request",
                    "Patch requires an active, quick or document ID target",
                ));
            }
            if edits.is_empty() || edits.len() > MAX_PATCH_EDITS {
                return Err(invalid_request(format!(
                    "A patch carries between 1 and {MAX_PATCH_EDITS} edits"
                )));
            }
            let source = checked_source(source)?;
            // Reject a bad payload before the viewports are flushed, so an invalid request never
            // costs the user a staging round trip.
            let edits = normalize_edits(&edits)?;
            let id = resolve_target(app, target).await?;
            // Freeze the viewports first: the patch is expressed against the body every window
            // already agrees on, exactly like a full-body write.
            let _guard = lifecycle::flush_document(app, id)
                .await
                .map_err(app_error)?;
            commands::with_library(app.clone(), move |app, _, Session { db, tracked }| {
                if !writable(db, id)? {
                    return Ok(Err(Failure::new(
                        "read_only",
                        "The document is open read-only",
                    )));
                }
                let outcome = match patch_body(db, id, base_version, &edits)? {
                    Ok(outcome) => outcome,
                    Err(failure) => return Ok(Err(failure)),
                };
                let applied_edits = outcome.edits.len();
                let snapshot_seq = outcome.snapshot_seq;
                commands::emit_document_patched(
                    app,
                    db,
                    PatchEvent {
                        doc_id: id,
                        doc_version: outcome.doc_version,
                        edits: outcome.edits,
                        source_tab_id: None,
                        origin: ChangeOrigin::Agent,
                        source,
                        snapshot_seq,
                        window_id: None,
                    },
                )?;
                let mut summary = storage::document_summary(db, id)?;
                let mut published = false;
                if publish && summary.path.is_some() {
                    summary = commands::publish_with_events(app, db, tracked, id, None, false)?;
                    published = !summary.pending;
                }
                Ok(Ok(json!({"doc_id": id, "doc_version": outcome.doc_version,
                    "applied_edits": applied_edits, "snapshot_seq": snapshot_seq,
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
            assert_eq!(
                write_body(db, id, 0, "agent")?
                    .expect("write version")
                    .doc_version,
                1
            );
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
            let handle = tokio::spawn(serve(
                info.pipe.clone(),
                info.token.clone(),
                server,
                EventBus::new(),
                move |command| {
                    let library = library.clone();
                    let info = info.clone();
                    async move {
                        let mut conflict = None;
                        let result = library.access(|Session { db, .. }| {
                            let layouts = session::list(db)?
                                .into_iter()
                                .map(|layout| (layout, true))
                                .collect::<Vec<_>>();
                            match command {
                                AgentCommand::Status => Ok(status_payload(
                                    &info,
                                    &layouts,
                                    &inventory(db, &layouts, |_| false)?,
                                )),
                                AgentCommand::List => {
                                    Ok(json!({"windows": inventory(db, &layouts, |_| false)?}))
                                }
                                AgentCommand::Draft { body, .. } => {
                                    let tx = db.transaction()?;
                                    let id = storage::insert_scratch_with_body(&tx, &body)?;
                                    let mut layout =
                                        WindowSession::new("editor-1".into(), WindowKind::Editor);
                                    layout.insert_tab(session::WindowTab::new(id, false), 0);
                                    session::save(&tx, &mut layout)?;
                                    tx.commit()?;
                                    Ok(json!({"doc_id": id}))
                                }
                                AgentCommand::Read { target } => {
                                    read_body(&library, db, target_doc(db, target, &layouts)?)
                                }
                                AgentCommand::Write {
                                    target,
                                    base_version,
                                    body,
                                    ..
                                } => {
                                    let id = target_doc(db, target, &layouts)?;
                                    match write_body(db, id, base_version, &body)? {
                                        Ok(outcome) => Ok(json!({
                                            "doc_version": outcome.doc_version,
                                            "snapshot": archive::read(db, id, 1)?,
                                            "snapshot_seq": outcome.snapshot_seq,
                                        })),
                                        Err(error) => {
                                            conflict = Some(error);
                                            Ok(Value::Null)
                                        }
                                    }
                                }
                                AgentCommand::Open { .. } => {
                                    Err("Opening a native window requires the GUI".into())
                                }
                                AgentCommand::Patch { .. } => {
                                    Err("Patch needs the full host".into())
                                }
                                AgentCommand::Subscribe { .. } => {
                                    Err("Subscribe is handled during the upgrade".into())
                                }
                                AgentCommand::SetStatus { .. } => {
                                    Err("Status slots need a live AppHandle".into())
                                }
                            }
                        });
                        if let Some(error) = conflict {
                            return Err(error);
                        }
                        result.map_err(app_error)
                    }
                },
            ));
            let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
                let token = &manifest.token;
                let invalid = request(&manifest, "invalid", AgentCommand::Status)?;
                assert!(
                    matches!(invalid, Response::Err { error } if error.error == "unauthorized")
                );
                assert_eq!(
                    ok(request(&manifest, token, AgentCommand::Status)?)["running"],
                    true
                );
                let id = ok(request(
                    &manifest,
                    token,
                    AgentCommand::Draft {
                        quick: false,
                        new_window: false,
                        body: "原稿".into(),
                    },
                )?)["doc_id"]
                    .as_i64()
                    .expect("draft ID");
                let list = ok(request(&manifest, token, AgentCommand::List)?);
                assert_eq!(list["windows"][0]["tabs"][0]["doc_id"], id);
                assert_eq!(
                    ok(request(
                        &manifest,
                        token,
                        AgentCommand::Read {
                            target: Target::Active
                        }
                    )?)["body"],
                    "原稿"
                );
                let write = |base_version| {
                    request(
                        &manifest,
                        token,
                        AgentCommand::Write {
                            target: Target::Doc(id),
                            base_version,
                            body: "updated".into(),
                            publish: false,
                            source: None,
                        },
                    )
                };
                let result = ok(write(0)?);
                assert_eq!(result["doc_version"], 1);
                assert_eq!(result["snapshot"], "原稿");
                // The returned snapshot seq really addresses the pre-write body.
                assert_eq!(result["snapshot_seq"], 1);
                assert!(
                    matches!(write(0)?, Response::Err { error } if error.error == "version_conflict"
                    && error.current_version == Some(1) && error.base_version == Some(0))
                );
                assert_eq!(
                    ok(request(
                        &manifest,
                        token,
                        AgentCommand::Read {
                            target: Target::Doc(id)
                        }
                    )?)["body"],
                    "updated"
                );
                Ok(())
            })
            .await?;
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

    /// A scratch document holding exactly `body`, already at version 1.
    fn seeded(root: &Path, body: &str) -> Result<(Library, i64)> {
        let library = Library::open(root, root, false)?;
        let id = library.access(|Session { db, .. }| {
            let id = storage::insert_scratch(db)?;
            write_body(db, id, 0, body)?.expect("seed write");
            Ok(id)
        })?;
        Ok((library, id))
    }

    /// Apply one patch and return its outcome plus the exact body it produced.
    fn apply(
        library: &Library,
        id: i64,
        base: u64,
        edits: &[PatchEdit],
    ) -> Result<(PatchedOutcome, String)> {
        library.access(|Session { db, .. }| {
            let outcome = patch_body(db, id, base, edits)?.expect("patch applies");
            let body = chunks::read_body(db, id)?;
            Ok((outcome, body))
        })
    }

    #[test]
    fn patch_replaces_distant_lines_and_snapshots_the_body_it_replaced() -> Result<()> {
        let root = tempfile::tempdir()?;
        let lines: Vec<String> = (1..=2900).map(|n| format!("第{n}行")).collect();
        let original = lines.join("\n");
        let (library, id) = seeded(root.path(), &original)?;
        // Five edits against one base version: two far-apart replacements, a head insert, an EOF
        // append and a deleted middle line. Line numbers all describe the pre-patch document.
        let (first, body) = apply(
            &library,
            id,
            1,
            &[
                PatchEdit::Lines {
                    start_line: 5,
                    end_line: 5,
                    insert: Some("AI 改写的第五行".into()),
                },
                PatchEdit::Lines {
                    start_line: 2900,
                    end_line: 2900,
                    insert: Some("AI 改写的末行".into()),
                },
                PatchEdit::Lines {
                    start_line: 1,
                    end_line: 0,
                    insert: Some("文首插入".into()),
                },
                PatchEdit::Lines {
                    start_line: 2901,
                    end_line: 2900,
                    insert: Some("文末追加".into()),
                },
                PatchEdit::Lines {
                    start_line: 100,
                    end_line: 100,
                    insert: None,
                },
            ],
        )?;
        assert_eq!(first.doc_version, 2);
        assert_eq!(first.edits.len(), 5);
        let mut expected = vec!["文首插入".to_owned()];
        for n in 1..=2900 {
            if n == 100 {
                continue;
            }
            expected.push(match n {
                5 => "AI 改写的第五行".to_owned(),
                2900 => "AI 改写的末行".to_owned(),
                _ => format!("第{n}行"),
            });
        }
        expected.push("文末追加".to_owned());
        let after_first = expected.join("\n");
        assert_eq!(body, after_first);
        // The snapshot must hold the text exactly as it was before the patch.
        let seq = first.snapshot_seq.expect("a pre-edit snapshot");
        library.access(|Session { db, .. }| {
            assert_eq!(archive::read(db, id, seq)?, original);
            Ok(())
        })?;

        // A second batch works on the new version and can delete both a middle and the last line.
        let (second, body) = apply(
            &library,
            id,
            2,
            &[
                PatchEdit::Lines {
                    start_line: 3,
                    end_line: 3,
                    insert: None,
                },
                PatchEdit::Lines {
                    start_line: 2901,
                    end_line: 2901,
                    insert: None,
                },
            ],
        )?;
        assert_eq!(second.doc_version, 3);
        expected.remove(2);
        expected.pop();
        assert_eq!(body, expected.join("\n"));
        assert!(!body.ends_with('\n'));
        let seq = second.snapshot_seq.expect("a pre-edit snapshot");
        library.access(|Session { db, .. }| {
            assert_eq!(archive::read(db, id, seq)?, after_first);
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn patch_line_numbers_and_utf16_offsets_land_on_the_same_text() -> Result<()> {
        let root = tempfile::tempdir()?;
        let original = "一\n二\n三\n四\n五\n六\n七\n八\n九\n十";
        let (library, id) = seeded(root.path(), original)?;
        // Line 2 replacement, line 9 deletion and a raw offset edit on line 1 in one batch.
        let (outcome, body) = apply(
            &library,
            id,
            1,
            &[
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 2,
                    insert: Some("二改".into()),
                },
                PatchEdit::Lines {
                    start_line: 9,
                    end_line: 9,
                    insert: None,
                },
                PatchEdit::Range {
                    from: 0,
                    to: 1,
                    insert: "壹".into(),
                },
            ],
        )?;
        assert_eq!(outcome.doc_version, 2);
        assert_eq!(body, "壹\n二改\n三\n四\n五\n六\n七\n八\n十");

        // Line inserts keep the line they were placed before.
        let (_, body) = apply(
            &library,
            id,
            2,
            &[PatchEdit::Lines {
                start_line: 1,
                end_line: 0,
                insert: Some("序".into()),
            }],
        )?;
        assert_eq!(body, "序\n壹\n二改\n三\n四\n五\n六\n七\n八\n十");

        // CRLF and CR payloads are folded into `\n`, exactly like a full-body write.
        let (_, body) = apply(
            &library,
            id,
            3,
            &[PatchEdit::Range {
                from: 0,
                to: 0,
                insert: "甲\r\n乙\r丙".into(),
            }],
        )?;
        assert_eq!(body, "甲\n乙\n丙序\n壹\n二改\n三\n四\n五\n六\n七\n八\n十");

        // An empty document takes the insert as its body, without a phantom blank line.
        library.access(|Session { db, .. }| {
            storage::replace_content(db, id, "")?;
            Ok(())
        })?;
        let (_, body) = apply(
            &library,
            id,
            4,
            &[PatchEdit::Lines {
                start_line: 1,
                end_line: 0,
                insert: Some("白纸".into()),
            }],
        )?;
        assert_eq!(body, "白纸");
        Ok(())
    }

    #[test]
    fn invalid_patches_are_refused_before_the_body_is_touched() -> Result<()> {
        let root = tempfile::tempdir()?;
        // Line 1 holds a surrogate pair, so UTF-16 offset 1 falls inside it.
        let original = "😀甲\n乙\n丙";
        let (library, id) = seeded(root.path(), original)?;
        let cases = [
            ("empty edits", 1u64, Vec::new(), "invalid_request"),
            (
                "overlapping lines",
                1,
                vec![
                    PatchEdit::Lines {
                        start_line: 2,
                        end_line: 2,
                        insert: Some("x".into()),
                    },
                    PatchEdit::Lines {
                        start_line: 2,
                        end_line: 3,
                        insert: Some("y".into()),
                    },
                ],
                "invalid_request",
            ),
            (
                "two inserts at one offset",
                1,
                vec![
                    PatchEdit::Lines {
                        start_line: 2,
                        end_line: 1,
                        insert: Some("a".into()),
                    },
                    PatchEdit::Lines {
                        start_line: 2,
                        end_line: 1,
                        insert: Some("b".into()),
                    },
                ],
                "invalid_request",
            ),
            (
                "line zero",
                1,
                vec![PatchEdit::Lines {
                    start_line: 0,
                    end_line: 0,
                    insert: Some("x".into()),
                }],
                "invalid_request",
            ),
            (
                "line past the end",
                1,
                vec![PatchEdit::Lines {
                    start_line: 4,
                    end_line: 4,
                    insert: Some("x".into()),
                }],
                "invalid_request",
            ),
            (
                "backwards line range",
                1,
                vec![PatchEdit::Lines {
                    start_line: 3,
                    end_line: 1,
                    insert: Some("x".into()),
                }],
                "invalid_request",
            ),
            (
                "surrogate split",
                1,
                vec![PatchEdit::Range {
                    from: 1,
                    to: 1,
                    insert: "x".into(),
                }],
                "invalid_request",
            ),
            (
                "range past the end",
                1,
                vec![PatchEdit::Range {
                    from: 0,
                    to: 999,
                    insert: "x".into(),
                }],
                "invalid_request",
            ),
            (
                "NUL in an insert",
                1,
                vec![PatchEdit::Range {
                    from: 0,
                    to: 0,
                    insert: "甲\0乙".into(),
                }],
                "invalid_request",
            ),
            (
                "stale base version",
                0,
                vec![PatchEdit::Lines {
                    start_line: 1,
                    end_line: 1,
                    insert: Some("x".into()),
                }],
                "version_conflict",
            ),
        ];
        for (name, base, edits, code) in cases {
            let failure = library.access(|Session { db, .. }| {
                Ok(patch_body(db, id, base, &edits)?.expect_err(name))
            })?;
            assert_eq!(failure.error, code, "{name}");
        }
        // Nothing was applied and no extra snapshot was taken for a refused patch.
        library.access(|Session { db, .. }| {
            assert_eq!(chunks::read_body(db, id)?, original);
            assert_eq!(storage::document_version(db, id)?, 1);
            assert_eq!(archive::list(db, id)?.len(), 1);
            Ok(())
        })
    }
}
