//! External pipes: the local command-line tools a selection can be sent through.
//!
//! A pipe is one row of `<data_dir>/pipes.json`, written by the user, never by the front end.
//! That file is the whole trust boundary: the webview may name a `pipe_id` and hand over a
//! selection, and nothing else. The command line, its arguments and its timeout are looked up
//! here, so no IPC payload can ever reach a process spawn, and a spawn is always
//! `Command::new(&command).args(&args)` — never a shell, never a concatenated string.
//!
//! A broken row never breaks the application: every entry is validated on its own and an
//! invalid one is skipped with a note on stderr, so a typo costs one pipe and not the run.
use super::Ipc;
use crate::{events::valid_source, runtime::RuntimeProfile, windows};
use serde::{Deserialize, Serialize};
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::OnceLock,
    time::Duration,
};
use tauri::{AppHandle, Manager, WebviewWindow};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    sync::{Notify, Semaphore},
};

/// A menu of a dozen tools is already more than anyone reads.
const MAX_PIPES: usize = 12;
const DEFAULT_TIMEOUT_MS: u64 = 15_000;
const MIN_TIMEOUT_MS: u64 = 1_000;
const MAX_TIMEOUT_MS: u64 = 60_000;
/// A pipe name is a menu label, not a paragraph.
const NAME_LIMIT: usize = 32;
/// `pipes.json` is a short hand-written list; anything bigger is a mistake or an attack.
const CONFIG_LIMIT: usize = 64 * 1024;
/// The largest selection a pipe may be handed, in bytes of UTF-8.
const INPUT_LIMIT: usize = 1024 * 1024;
/// Output caps: a tool that prints a novel must not pin memory for the whole run.
const STDOUT_LIMIT: usize = 2 * 1024 * 1024;
const STDERR_LIMIT: usize = 64 * 1024;
/// The document formats a pipe may declare. Anything else is dropped.
const FORMATS: [&str; 2] = ["txt", "md"];
/// `CREATE_NO_WINDOW`: without it a console tool such as `python` flashes a black window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;
/// How much of a failing tool's first stderr line is worth showing.
const FAILURE_LIMIT: usize = 200;
const PIPE_CONCURRENCY: usize = 4;
static PIPE_SEMAPHORE: OnceLock<Semaphore> = OnceLock::new();

/// One validated row of `pipes.json`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PipeConfig {
    pub id: String,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub timeout_ms: u64,
    pub formats: Vec<String>,
}

/// What the front end is allowed to know about a pipe: enough to build a menu, and nothing
/// about the local command line behind it.
#[derive(Clone, Debug, Serialize)]
pub struct PipeSummary {
    pub id: String,
    pub name: String,
    pub formats: Vec<String>,
}

/// One rejected or ignored part of `pipes.json`, with a reason the settings panel can show.
#[derive(Clone, Debug, Serialize)]
pub struct PipeIssue {
    /// 0-based row index; `None` when the whole file is at fault.
    pub index: Option<usize>,
    /// The id as written, when the row had one, so the reader can find the line again.
    pub id: Option<String>,
    pub message: String,
}

/// Everything the settings panel may know about `pipes.json`: the rows that loaded and the
/// readable reasons the others did not. It never carries a command or an argument.
#[derive(Clone, Debug, Serialize)]
pub struct PipeListing {
    pub pipes: Vec<PipeSummary>,
    pub issues: Vec<PipeIssue>,
    pub path: String,
    pub exists: bool,
}

/// A row extracted from `pipes.json`, before semantic validation.
struct RawPipe {
    id: String,
    name: String,
    command: String,
    args: Vec<String>,
    timeout_ms: Option<u64>,
    formats: Option<Vec<String>>,
}

fn pipes_path(app: &AppHandle) -> PathBuf {
    app.state::<RuntimeProfile>().data_dir.join("pipes.json")
}

/// Read and validate `pipes.json`. A missing, empty or unreadable file simply means "no pipes";
/// an invalid row is skipped with a note and never fails the whole load.
pub fn load_pipes(path: &Path) -> Vec<PipeConfig> {
    scan_pipes(path).0
}

/// Read `pipes.json` together with every reason a row was skipped, for the settings panel.
pub fn inspect_pipes(path: &Path) -> PipeListing {
    let (pipes, issues) = scan_pipes(path);
    PipeListing {
        pipes: pipes.iter().map(summary_of).collect(),
        issues,
        path: path.display().to_string(),
        exists: path.is_file(),
    }
}

/// The one scanner behind both [`load_pipes`] and [`inspect_pipes`], so the menu and the
/// diagnostics can never disagree about which rows are valid.
fn scan_pipes(path: &Path) -> (Vec<PipeConfig>, Vec<PipeIssue>) {
    let mut issues: Vec<PipeIssue> = Vec::new();
    match std::fs::symlink_metadata(path) {
        Ok(meta) => match crate::folders::is_disallowed_reparse_point_with_meta(path, &meta) {
            Ok(true) => {
                note(
                    &mut issues,
                    None,
                    None,
                    "pipes.json is a symlink or junction; no external pipe is available".to_owned(),
                );
                return (Vec::new(), issues);
            }
            Ok(false) => {}
            Err(error) => {
                note(
                    &mut issues,
                    None,
                    None,
                    format!("pipes.json could not be inspected: {error}"),
                );
                return (Vec::new(), issues);
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (Vec::new(), issues),
        Err(error) => {
            note(
                &mut issues,
                None,
                None,
                format!("pipes.json could not be inspected: {error}"),
            );
            return (Vec::new(), issues);
        }
    }
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) => {
            // A file that is not there is simply "no pipes"; anything else is worth a note.
            if error.kind() != std::io::ErrorKind::NotFound {
                note(
                    &mut issues,
                    None,
                    None,
                    format!("pipes.json could not be opened: {error}"),
                );
            }
            return (Vec::new(), issues);
        }
    };
    // One byte past the cap is read on purpose: it is how an oversized file is detected
    // without ever buffering more than `CONFIG_LIMIT + 1` bytes.
    let mut text = String::new();
    if file
        .take((CONFIG_LIMIT + 1) as u64)
        .read_to_string(&mut text)
        .is_err()
    {
        note(
            &mut issues,
            None,
            None,
            "pipes.json is not readable UTF-8 text; no external pipe is available".to_owned(),
        );
        return (Vec::new(), issues);
    }
    if text.len() > CONFIG_LIMIT {
        note(
            &mut issues,
            None,
            None,
            format!(
                "pipes.json is larger than {CONFIG_LIMIT} bytes; no external pipe is available"
            ),
        );
        return (Vec::new(), issues);
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if text.trim().is_empty() {
        return (Vec::new(), issues);
    }
    let rows = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Array(rows)) => rows,
        Ok(_) => {
            note(
                &mut issues,
                None,
                None,
                "pipes.json is not a JSON array; no external pipe is available".to_owned(),
            );
            return (Vec::new(), issues);
        }
        Err(error) => {
            note(
                &mut issues,
                None,
                None,
                format!("pipes.json could not be parsed ({error}); no external pipe is available"),
            );
            return (Vec::new(), issues);
        }
    };
    let mut pipes: Vec<PipeConfig> = Vec::new();
    for (index, row) in rows.into_iter().enumerate() {
        if pipes.len() == MAX_PIPES {
            note(
                &mut issues,
                None,
                None,
                format!(
                    "pipes.json holds more than {MAX_PIPES} pipes; every entry after the first \
                     {MAX_PIPES} is ignored"
                ),
            );
            break;
        }
        // The id is read before the row is consumed so a rejected entry still names its line.
        let id = row
            .get("id")
            .and_then(|value| value.as_str())
            .map(str::to_owned);
        let raw = match parse_raw_pipe(row) {
            Ok(raw) => raw,
            Err(message) => {
                note(&mut issues, Some(index), id.as_deref(), message);
                continue;
            }
        };
        match validate_pipe(&raw, &pipes) {
            Ok(pipe) => pipes.push(pipe),
            Err(message) => note(&mut issues, Some(index), Some(raw.id.trim()), message),
        }
    }
    (pipes, issues)
}

/// Extract a pipe row from raw JSON without ever echoing `command` or `args` into errors.
fn parse_raw_pipe(row: serde_json::Value) -> Result<RawPipe, String> {
    let serde_json::Value::Object(mut map) = row else {
        return Err("This entry is not a JSON object".to_owned());
    };
    let take_required_string = |map: &mut serde_json::Map<String, serde_json::Value>,
                                key: &str|
     -> Result<String, String> {
        match map.remove(key) {
            Some(serde_json::Value::String(value)) => Ok(value),
            Some(_) => Err(format!("The pipe `{key}` must be a string")),
            None => Err(format!("The pipe is missing its `{key}` field")),
        }
    };
    let id = take_required_string(&mut map, "id")?;
    let name = take_required_string(&mut map, "name")?;
    let command = take_required_string(&mut map, "command")?;
    let args = match map.remove("args") {
        None => Vec::new(),
        Some(serde_json::Value::Array(items)) => items
            .into_iter()
            .map(|item| match item {
                serde_json::Value::String(value) => Ok(value),
                _ => Err("The pipe `args` must be an array of strings".to_owned()),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err("The pipe `args` must be an array of strings".to_owned()),
    };
    let timeout_ms =
        match map.remove("timeout_ms") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::Number(number)) => Some(number.as_u64().ok_or_else(|| {
                "The pipe `timeout_ms` must be a non-negative integer".to_owned()
            })?),
            Some(_) => {
                return Err("The pipe `timeout_ms` must be a non-negative integer".to_owned());
            }
        };
    let formats = match map.remove("formats") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Array(items)) => Some(
            items
                .into_iter()
                .map(|item| match item {
                    serde_json::Value::String(value) => Ok(value),
                    _ => Err("The pipe `formats` must be an array of strings".to_owned()),
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Some(_) => return Err("The pipe `formats` must be an array of strings".to_owned()),
    };
    Ok(RawPipe {
        id,
        name,
        command,
        args,
        timeout_ms,
        formats,
    })
}

/// Record one issue and keep the stderr note the logs have always carried.
fn note(issues: &mut Vec<PipeIssue>, index: Option<usize>, id: Option<&str>, message: String) {
    eprintln!("pipes.json: {message}");
    issues.push(PipeIssue {
        index,
        id: id.map(str::to_owned),
        message,
    });
}

fn summary_of(pipe: &PipeConfig) -> PipeSummary {
    PipeSummary {
        id: pipe.id.clone(),
        name: pipe.name.clone(),
        formats: pipe.formats.clone(),
    }
}

/// Turn one raw row into a pipe, or reject it with a reason the settings panel can show.
fn validate_pipe(raw: &RawPipe, taken: &[PipeConfig]) -> Result<PipeConfig, String> {
    let id = raw.id.trim();
    if !valid_source(id) {
        return Err(format!(
            "The id {:?} is not a slug (^[a-z0-9][a-z0-9_-]{{0,31}}$)",
            raw.id
        ));
    }
    if taken.iter().any(|pipe| pipe.id == id) {
        return Err(format!("The id {id} is already used by an earlier pipe"));
    }
    let name = raw.name.trim();
    if name.is_empty() {
        return Err("The pipe has no name".to_owned());
    }
    if name.chars().count() > NAME_LIMIT {
        return Err(format!("The name is longer than {NAME_LIMIT} characters"));
    }
    let command = raw.command.trim();
    if command.is_empty() {
        return Err("The pipe names no command".to_owned());
    }
    if command.contains('\0') || raw.args.iter().any(|arg| arg.contains('\0')) {
        return Err("The command and arguments must not contain NUL bytes".to_owned());
    }
    Ok(PipeConfig {
        id: id.to_owned(),
        name: name.to_owned(),
        command: command.to_owned(),
        args: raw.args.clone(),
        timeout_ms: raw
            .timeout_ms
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS),
        formats: formats_of(raw.formats.clone()),
    })
}

/// Keep only the formats this build knows. A row that lists nothing usable falls back to the
/// default pair, so a typo hides a pipe from no menu at all.
fn formats_of(raw: Option<Vec<String>>) -> Vec<String> {
    let Some(raw) = raw else {
        return FORMATS.iter().map(|format| (*format).to_owned()).collect();
    };
    let mut kept: Vec<String> = Vec::new();
    for format in raw {
        let format = format.trim().to_ascii_lowercase();
        if FORMATS.contains(&format.as_str()) && !kept.contains(&format) {
            kept.push(format);
        }
    }
    if kept.is_empty() {
        FORMATS.iter().map(|format| (*format).to_owned()).collect()
    } else {
        kept
    }
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_external_pipes(app: AppHandle, window: WebviewWindow) -> Ipc<Vec<PipeSummary>> {
    windows::require_editor(&window)?;
    let path = pipes_path(&app);
    tokio::task::spawn_blocking(move || inspect_pipes(&path).pipes)
        .await
        .map_err(|error| format!("Could not list external pipes: {error}"))
}

/// What the settings panel shows: the menu rows plus one readable note per skipped row.
#[tauri::command(rename_all = "snake_case")]
pub async fn inspect_external_pipes(app: AppHandle, window: WebviewWindow) -> Ipc<PipeListing> {
    windows::require_app_window(&window)?;
    let path = pipes_path(&app);
    tokio::task::spawn_blocking(move || inspect_pipes(&path))
        .await
        .map_err(|error| format!("Could not inspect external pipes: {error}"))
}

/// Reveal `pipes.json` in Explorer, or its folder when the file has not been created yet.
#[tauri::command(rename_all = "snake_case")]
pub async fn open_pipes_config_dir(app: AppHandle, window: WebviewWindow) -> Ipc<()> {
    windows::require_app_window(&window)?;
    let profile = app.state::<RuntimeProfile>();
    let path = pipes_path(&app);
    let data_dir = profile.data_dir.clone();
    tokio::task::spawn_blocking(move || {
        let (target, select) = if path.is_file() {
            (path, true)
        } else {
            (data_dir, false)
        };
        super::explorer(&target, select).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Could not open the pipes config directory: {error}"))?
}

/// A safe, ready-to-edit example written only when there is nothing to lose.
const TEMPLATE: &str = r#"[
  {
    "id": "upper",
    "name": "转大写（示例）",
    "_comment": "Example: command and args only ever live in this file, never in the UI. 把选中文本转成大写；请替换成你自己的工具。",
    "command": "python",
    "args": ["-c", "import sys; sys.stdout.write(sys.stdin.read().upper())"],
    "timeout_ms": 15000,
    "formats": ["txt", "md"]
  }
]
"#;

/// Write the example `pipes.json`, but never over a file the reader already filled in.
#[tauri::command(rename_all = "snake_case")]
pub async fn create_pipes_template(app: AppHandle, window: WebviewWindow) -> Ipc<String> {
    windows::require_app_window(&window)?;
    let path = pipes_path(&app);
    tokio::task::spawn_blocking(move || write_pipes_template(&path))
        .await
        .map_err(|error| format!("Could not create the pipes template: {error}"))?
}

fn write_pipes_template(path: &Path) -> Result<String, String> {
    let mut existing_empty = false;
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if crate::folders::is_disallowed_reparse_point_with_meta(path, &meta)
                .map_err(|error| format!("Could not inspect {}: {error}", path.display()))?
            {
                return Err(format!(
                    "pipes.json is a symlink or junction and was left untouched ({})",
                    path.display()
                ));
            }
            if !meta.is_file() {
                return Err(format!(
                    "pipes.json already exists and is not a file; it was left untouched ({})",
                    path.display()
                ));
            }
            let file = std::fs::File::open(path).map_err(|error| {
                format!(
                    "pipes.json already exists but could not be read ({error}); it was left \
                     untouched"
                )
            })?;
            let mut existing = String::new();
            if file
                .take((CONFIG_LIMIT + 1) as u64)
                .read_to_string(&mut existing)
                .is_err()
            {
                return Err(
                    "pipes.json already exists but could not be read as UTF-8; it was left \
                     untouched"
                        .to_owned(),
                );
            }
            if existing.len() > CONFIG_LIMIT {
                return Err(format!(
                    "pipes.json already exists and is larger than {CONFIG_LIMIT} bytes; it was \
                     left untouched ({})",
                    path.display()
                ));
            }
            let trimmed = existing
                .strip_prefix('\u{feff}')
                .unwrap_or(&existing)
                .trim();
            if !trimmed.is_empty() {
                return Err(format!(
                    "pipes.json already exists and is not empty; it was left untouched ({})",
                    path.display()
                ));
            }
            existing_empty = true;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!("Could not inspect {}: {error}", path.display()));
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
    }
    let mut file = if existing_empty {
        OpenOptions::new().write(true).truncate(true).open(path)
    } else {
        OpenOptions::new().write(true).create_new(true).open(path)
    }
    .map_err(|error| format!("Could not write {}: {error}", path.display()))?;
    file.write_all(TEMPLATE.as_bytes())
        .map_err(|error| format!("Could not write {}: {error}", path.display()))?;
    Ok(path.display().to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn run_external_pipe(
    app: AppHandle,
    window: WebviewWindow,
    pipe_id: String,
    input: String,
) -> Ipc<String> {
    windows::require_editor(&window)?;
    if input.len() > INPUT_LIMIT {
        return Err(format!(
            "The selection is too large for a pipe ({} bytes, limit {INPUT_LIMIT})",
            input.len()
        ));
    }
    // The front end names a pipe and nothing else: the command line comes from the file only.
    let path = pipes_path(&app);
    let pipes = tokio::task::spawn_blocking(move || load_pipes(&path))
        .await
        .map_err(|error| format!("Could not load external pipes: {error}"))?;
    let config = pipes
        .into_iter()
        .find(|pipe| pipe.id == pipe_id)
        .ok_or_else(|| format!("No external pipe is named {pipe_id}"))?;
    execute(&config, input).await
}

/// Feed a selection to a pipe on stdin and hand back what it wrote on stdout.
async fn execute(config: &PipeConfig, input: String) -> Ipc<String> {
    let _permit = PIPE_SEMAPHORE
        .get_or_init(|| Semaphore::new(PIPE_CONCURRENCY))
        .acquire()
        .await
        .map_err(|error| format!("Could not schedule the pipe {}: {error}", config.name))?;
    let mut command = tokio::process::Command::new(&config.command);
    command
        .args(&config.args)
        .current_dir(std::env::temp_dir())
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // A console tool would otherwise flash a black window for the length of the run.
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    #[cfg(windows)]
    let process_job = quany_win::ProcessJob::new()
        .map_err(|error| format!("Could not prepare the pipe {} job: {error}", config.name))?;
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start the pipe {}: {error}", config.name))?;
    #[cfg(windows)]
    {
        let assigned = match child.raw_handle() {
            Some(handle) => process_job.assign_suspended_raw_handle(handle as isize),
            None => Err(std::io::Error::other(
                "Tokio did not expose the spawned process handle",
            )),
        };
        if let Err(error) = assigned {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(format!(
                "Could not contain the pipe {}: {error}",
                config.name
            ));
        }
    }
    let mut stdin = child.stdin.take().ok_or("The pipe has no standard input")?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or("The pipe has no standard output")?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or("The pipe has no standard error")?;

    // Writing, reading stdout and reading stderr all have to make progress at once: a tool that
    // fills a pipe buffer while the editor is still writing would otherwise deadlock.
    let mut writer = tauri::async_runtime::spawn(async move {
        // A tool that stops reading early reports itself through its exit code and stderr, so a
        // failed write is not an error of its own. Leaving `stdin` to fall out of scope is what
        // closes the stream and tells the tool the selection is complete.
        let _ = stdin.write_all(input.as_bytes()).await;
        let _ = stdin.shutdown().await;
    });
    let out_buf = std::sync::Arc::new(std::sync::Mutex::new(ReadBuffer::default()));
    let err_buf = std::sync::Arc::new(std::sync::Mutex::new(ReadBuffer::default()));
    let out_overflow = std::sync::Arc::new(Notify::new());
    let out_shared = out_buf.clone();
    let err_shared = err_buf.clone();
    let overflow_signal = out_overflow.clone();
    let mut out = tauri::async_runtime::spawn(async move {
        read_limited_into(&mut stdout, STDOUT_LIMIT, out_shared, Some(overflow_signal)).await;
    });
    let mut err = tauri::async_runtime::spawn(async move {
        read_limited_into(&mut stderr, STDERR_LIMIT, err_shared, None).await;
    });

    // The handles are awaited by reference so that a timeout leaves them ours to abort.
    let collected = tokio::time::timeout(Duration::from_millis(config.timeout_ms), async {
        let (status, output_overflow) = loop {
            match child.try_wait() {
                Ok(Some(status)) => break (Ok(status), false),
                Ok(None) => {}
                Err(error) => break (Err(error), false),
            }
            if tokio::time::timeout(Duration::from_millis(10), out_overflow.notified())
                .await
                .is_ok()
            {
                let _ = child.kill().await;
                break (child.wait().await, true);
            }
        };
        let _ = tokio::time::timeout(Duration::from_millis(100), &mut writer).await;
        writer.abort();
        // Give stdout/stderr a short grace period to drain after child exit; if a grandchild
        // inherited the handles and keeps them open, abort without stalling until timeout_ms.
        let _ = tokio::time::timeout(Duration::from_millis(250), async {
            let _ = (&mut out).await;
            let _ = (&mut err).await;
        })
        .await;
        out.abort();
        err.abort();
        (status, output_overflow)
    })
    .await;
    let (status, output_overflow) = match collected {
        Ok(result) => result,
        Err(_) => {
            // The timeout dropped the wait, so the child is still ours to stop, and so are
            // the three readers: without an explicit abort they would outlive the run.
            let _ = child.kill().await;
            let _ = child.wait().await;
            writer.abort();
            out.abort();
            err.abort();
            return Err(format!(
                "The pipe {} timed out after {} ms",
                config.name, config.timeout_ms
            ));
        }
    };
    if output_overflow {
        return Err(format!(
            "The pipe {} output exceeded the {STDOUT_LIMIT} byte limit",
            config.name
        ));
    }
    let status = status.map_err(|error| format!("The pipe {} failed: {error}", config.name))?;
    let (out, out_truncated, out_error) = out_buf
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let (err, _err_truncated, err_error) = err_buf
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(error) = out_error {
        return Err(format!("Could not read the pipe output: {error}"));
    }
    if !status.success() {
        if let Some(error) = err_error {
            return Err(format!("Could not read the pipe errors: {error}"));
        }
        return Err(failure(&config.name, status.code(), &err));
    }
    if out_truncated {
        // Silently replacing the selection with a clipped result would lose the user's text.
        return Err(format!(
            "The pipe {} output exceeded the {STDOUT_LIMIT} byte limit",
            config.name
        ));
    }
    decode_output(&config.name, &out)
}

fn decode_output(name: &str, out: &[u8]) -> Ipc<String> {
    let text = std::str::from_utf8(out)
        .map_err(|_| format!("The pipe {name} did not write valid UTF-8"))?;
    if text.contains('\0') {
        return Err(format!("The pipe {name} wrote a NUL byte"));
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

#[derive(Default)]
struct ReadBuffer {
    bytes: Vec<u8>,
    truncated: bool,
    error: Option<String>,
}

impl ReadBuffer {
    fn take(&mut self) -> (Vec<u8>, bool, Option<String>) {
        (
            std::mem::take(&mut self.bytes),
            self.truncated,
            self.error.take(),
        )
    }
}

async fn read_limited_into<R: AsyncRead + Unpin>(
    reader: &mut R,
    limit: usize,
    shared: std::sync::Arc<std::sync::Mutex<ReadBuffer>>,
    overflow: Option<std::sync::Arc<Notify>>,
) {
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => return,
            Ok(n) => {
                let mut guard = shared
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let remaining = limit.saturating_sub(guard.bytes.len());
                let take = n.min(remaining);
                guard.bytes.extend_from_slice(&chunk[..take]);
                if take < n && !guard.truncated {
                    guard.truncated = true;
                    if let Some(overflow) = &overflow {
                        overflow.notify_one();
                    }
                }
            }
            Err(error) => {
                shared
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .error = Some(error.to_string());
                return;
            }
        }
    }
}

/// Read at most `limit` bytes, so a runaway tool cannot pin memory for the whole run, and
/// report whether it had more to say. A truncated stdout is an error for the caller, never
/// a silently clipped replacement for the selection.
#[cfg(test)]
async fn read_limited<R: AsyncRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(ReadBuffer::default()));
    read_limited_into(reader, limit, shared.clone(), None).await;
    let (bytes, truncated, error) = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(error) = error {
        return Err(std::io::Error::other(error));
    }
    Ok((bytes, truncated))
}

/// Truncate to `limit` bytes without ever splitting a character.
fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// What the user sees when a pipe fails: its own first line of stderr, or the exit code.
fn failure(name: &str, code: Option<i32>, stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let first = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if first.is_empty() {
        match code {
            Some(code) => format!("The pipe {name} exited with code {code}"),
            None => format!("The pipe {name} was terminated"),
        }
    } else {
        format!("The pipe {name} failed: {}", clip(first, FAILURE_LIMIT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(dir: &tempfile::TempDir, body: &str) -> PathBuf {
        let path = dir.path().join("pipes.json");
        fs::write(&path, body).expect("pipes.json is written");
        path
    }

    /// No file, an empty file and a file that is not JSON all mean "this build has no pipes".
    #[test]
    fn a_missing_or_unreadable_file_yields_no_pipes() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        assert!(load_pipes(&dir.path().join("absent.json")).is_empty());
        assert!(load_pipes(&write(&dir, "")).is_empty());
        assert!(load_pipes(&write(&dir, "   \n")).is_empty());
        assert!(load_pipes(&write(&dir, "{ \"id\": \"a\" }")).is_empty());
        assert!(load_pipes(&write(&dir, "[ { \"id\": ")).is_empty());
    }

    /// A row that cannot be trusted is dropped on its own, and the good rows still load.
    #[test]
    fn invalid_rows_are_skipped_without_losing_the_valid_ones() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = write(
            &dir,
            r#"[
              { "id": "polish-zh", "name": "中文润色", "command": "python",
                "args": ["C:/scripts/polish.py"], "timeout_ms": 15000, "formats": ["txt", "md"] },
              { "id": "Bad Id", "name": "bad slug", "command": "python" },
              { "id": "polish-zh", "name": "duplicate", "command": "python" },
              { "id": "no-name", "name": "   ", "command": "python" },
              { "id": "long-name", "name": "一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十一二三",
                "command": "python" },
              { "id": "no-command", "name": "no command", "command": "  " },
              { "id": "not-an-object" },
              { "id": "upper", "name": "UPPER", "command": "python" }
            ]"#,
        );
        let pipes = load_pipes(&path);
        let ids: Vec<&str> = pipes.iter().map(|pipe| pipe.id.as_str()).collect();
        assert_eq!(ids, ["polish-zh", "upper"]);
        assert_eq!(pipes[0].name, "中文润色");
        assert_eq!(pipes[0].command, "python");
        assert_eq!(pipes[0].args, ["C:/scripts/polish.py"]);
        assert_eq!(pipes[0].formats, ["txt", "md"]);
        // A name of exactly the limit is fine; one character more is not.
        assert!(pipes
            .iter()
            .all(|pipe| pipe.name.chars().count() <= NAME_LIMIT));
    }

    /// Timeouts are clamped into a range that cannot hang the editor or kill a slow tool.
    #[test]
    fn timeouts_default_and_clamp() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = write(
            &dir,
            r#"[
              { "id": "default", "name": "default", "command": "python" },
              { "id": "short", "name": "short", "command": "python", "timeout_ms": 5 },
              { "id": "long", "name": "long", "command": "python", "timeout_ms": 900000 },
              { "id": "kept", "name": "kept", "command": "python", "timeout_ms": 20000 }
            ]"#,
        );
        let timeouts: Vec<u64> = load_pipes(&path)
            .iter()
            .map(|pipe| pipe.timeout_ms)
            .collect();
        assert_eq!(timeouts, [15_000, 1_000, 60_000, 20_000]);
    }

    /// Only the two formats this build knows survive, and a row that lists none keeps the default.
    #[test]
    fn formats_are_limited_to_what_the_editor_can_send() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = write(
            &dir,
            r#"[
              { "id": "mixed", "name": "mixed", "command": "python",
                "formats": ["MD", "exe", "txt", "txt"] },
              { "id": "none", "name": "none", "command": "python", "formats": ["exe"] },
              { "id": "default", "name": "default", "command": "python", "formats": [] }
            ]"#,
        );
        let formats: Vec<Vec<String>> = load_pipes(&path)
            .into_iter()
            .map(|pipe| pipe.formats)
            .collect();
        assert_eq!(formats[0], ["md", "txt"]);
        assert_eq!(formats[1], ["txt", "md"]);
        assert_eq!(formats[2], ["txt", "md"]);
    }

    /// The menu never grows past a dozen pipes, and the rows that fit are the first ones.
    #[test]
    fn at_most_a_dozen_pipes_are_kept() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let rows: Vec<String> = (0..20)
            .map(|index| {
                format!(
                    r#"{{ "id": "pipe-{index}", "name": "pipe {index}", "command": "python" }}"#
                )
            })
            .collect();
        let path = write(&dir, &format!("[{}]", rows.join(",")));
        let pipes = load_pipes(&path);
        assert_eq!(pipes.len(), MAX_PIPES);
        assert_eq!(pipes[0].id, "pipe-0");
        assert_eq!(pipes[MAX_PIPES - 1].id, "pipe-11");
    }

    /// A summary carries the menu fields and nothing about the local command line.
    #[test]
    fn a_summary_never_leaks_the_command_line() {
        let summary = PipeSummary {
            id: "polish-zh".into(),
            name: "中文润色".into(),
            formats: vec!["txt".into(), "md".into()],
        };
        let json = serde_json::to_string(&summary).expect("a summary serialises");
        assert!(json.contains("polish-zh"));
        assert!(!json.contains("command"));
        assert!(!json.contains("args"));
    }

    fn listing_of(dir: &tempfile::TempDir, body: &str) -> PipeListing {
        inspect_pipes(&write(dir, body))
    }

    /// An absent file is not an error: the panel just reports that there is nothing yet.
    #[test]
    fn a_missing_file_is_listed_as_absent_without_issues() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let listing = inspect_pipes(&dir.path().join("absent.json"));
        assert!(!listing.exists);
        assert!(listing.pipes.is_empty());
        assert!(listing.issues.is_empty());
        assert!(listing.path.ends_with("absent.json"));
    }

    /// A file-wide failure becomes exactly one readable note instead of silent empty pipes.
    #[test]
    fn a_broken_file_is_reported_as_one_readable_issue() {
        let dir = tempfile::tempdir().expect("a temporary directory");

        let listing = listing_of(&dir, r#"{ "id": "a" }"#);
        assert!(listing.exists);
        assert!(listing.pipes.is_empty());
        assert_eq!(listing.issues.len(), 1);
        assert_eq!(listing.issues[0].index, None);
        assert!(listing.issues[0].id.is_none());
        assert!(listing.issues[0].message.contains("not a JSON array"));

        let listing = listing_of(&dir, "[ { \"id\": ");
        assert_eq!(listing.issues.len(), 1);
        assert!(listing.issues[0].message.contains("could not be parsed"));
    }

    /// Every rejected row is reported with its own position and reason, next to the valid rows.
    #[test]
    fn each_rejected_row_gets_its_index_and_reason() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let listing = listing_of(
            &dir,
            r#"[
              { "id": "polish-zh", "name": "中文润色", "command": "python" },
              { "id": "Bad Id", "name": "bad slug", "command": "python" },
              { "id": "polish-zh", "name": "duplicate", "command": "python" },
              { "id": "no-name", "name": "   ", "command": "python" },
              { "id": "long-name", "name": "一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十一二三",
                "command": "python" },
              { "id": "no-command", "name": "no command", "command": "  " }
            ]"#,
        );
        let ids: Vec<&str> = listing.pipes.iter().map(|pipe| pipe.id.as_str()).collect();
        assert_eq!(ids, ["polish-zh"]);
        let positions: Vec<Option<usize>> =
            listing.issues.iter().map(|issue| issue.index).collect();
        assert_eq!(
            positions,
            [Some(1), Some(2), Some(3), Some(4), Some(5)],
            "every rejected row is reported at its own index"
        );
        assert_eq!(listing.issues[0].id.as_deref(), Some("Bad Id"));
        assert!(listing.issues[0].message.contains("is not a slug"));
        assert!(listing.issues[1].message.contains("already used"));
        assert!(listing.issues[2].message.contains("no name"));
        assert!(listing.issues[3].message.contains("longer than"));
        assert!(listing.issues[4].message.contains("names no command"));
    }

    /// The thirteenth pipe is not silently dropped: the panel gets one note about the cap.
    #[test]
    fn more_than_a_dozen_pipes_is_reported_once() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let rows: Vec<String> = (0..13)
            .map(|index| {
                format!(
                    r#"{{ "id": "pipe-{index}", "name": "pipe {index}", "command": "python" }}"#
                )
            })
            .collect();
        let listing = listing_of(&dir, &format!("[{}]", rows.join(",")));
        assert_eq!(listing.pipes.len(), MAX_PIPES);
        assert_eq!(listing.issues.len(), 1);
        assert_eq!(listing.issues[0].index, None);
        assert!(listing.issues[0].message.contains("more than 12 pipes"));
    }

    /// The example the settings panel writes must itself load cleanly, with no issues.
    #[test]
    fn the_template_is_a_valid_pipes_file() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let listing = listing_of(&dir, TEMPLATE);
        assert!(listing.issues.is_empty());
        assert_eq!(listing.pipes.len(), 1);
        assert_eq!(listing.pipes[0].id, "upper");
        assert_eq!(listing.pipes[0].formats, ["txt", "md"]);
    }

    /// What the panel receives never contains a command line, not even inside the reasons.
    #[test]
    fn a_listing_never_serialises_a_command_line() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let listing = listing_of(
            &dir,
            r#"[
              { "id": "upper", "name": "UPPER", "command": "python",
                "args": ["C:/secret/script.py"] },
              { "id": "upper", "name": "duplicate", "command": "python",
                "args": ["C:/secret/other.py"] }
            ]"#,
        );
        assert_eq!(listing.pipes.len(), 1);
        assert_eq!(listing.issues.len(), 1);
        let json = serde_json::to_string(&listing).expect("a listing serialises");
        assert!(json.contains("upper"));
        for forbidden in ["command", "args", "python", "script.py"] {
            assert!(!json.contains(forbidden), "the listing leaked {forbidden}");
        }
    }

    #[test]
    fn invalid_field_types_never_leak_command_or_args_values() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let listing = listing_of(
            &dir,
            r#"[
              { "id": "bad-args", "name": "Bad Args", "command": "python",
                "args": "--secret-token-xyz" },
              { "id": "bad-cmd", "name": "Bad Cmd", "command": ["top-secret-bin"] }
            ]"#,
        );
        assert!(listing.pipes.is_empty());
        assert_eq!(listing.issues.len(), 2);
        let json = serde_json::to_string(&listing).expect("a listing serialises");
        assert!(!json.contains("secret-token-xyz"));
        assert!(!json.contains("top-secret-bin"));
    }

    #[test]
    fn create_pipes_template_handles_bom_oversized_and_existing_files() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("pipes.json");

        // Fresh creation succeeds.
        assert!(write_pipes_template(&path).is_ok());
        assert_eq!(fs::read_to_string(&path).expect("read"), TEMPLATE);

        // Non-empty file is refused.
        assert!(write_pipes_template(&path).is_err());

        // BOM + whitespace counts as empty and gets replaced with the template.
        fs::write(&path, "\u{feff}   \r\n ").expect("write bom");
        assert!(write_pipes_template(&path).is_ok());
        assert_eq!(fs::read_to_string(&path).expect("read"), TEMPLATE);

        // Oversized file is refused.
        fs::write(&path, " ".repeat(CONFIG_LIMIT + 1)).expect("write huge");
        assert!(write_pipes_template(&path).is_err());
    }

    /// A failing tool is reported by its own first line of stderr, or by its exit code.
    #[test]
    fn a_failure_names_the_tool_and_its_first_line() {
        assert_eq!(
            failure("polish", Some(2), b"\n  boom: no model \nsecond line\n"),
            "The pipe polish failed: boom: no model"
        );
        assert_eq!(
            failure("polish", Some(3), b""),
            "The pipe polish exited with code 3"
        );
        assert_eq!(
            failure("polish", None, b"   \n"),
            "The pipe polish was terminated"
        );
        // A very long first line is clipped rather than shown whole.
        let long = failure("polish", Some(1), "x".repeat(4096).as_bytes());
        assert!(long.len() < 4096);
    }

    /// An oversized `pipes.json` is refused outright rather than half-parsed.
    #[test]
    fn an_oversized_config_file_yields_no_pipes() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let filler = " ".repeat(CONFIG_LIMIT);
        let body = format!(
            r#"[
              {{ "id": "polish-zh", "name": "中文润色", "command": "python" }}
            ]{filler}"#
        );
        assert!(body.len() > CONFIG_LIMIT);
        assert!(load_pipes(&write(&dir, &body)).is_empty());
    }

    /// Exactly `limit` bytes is a complete read; one byte more is reported as truncated
    /// instead of being handed back as if it were the whole output.
    #[test]
    fn read_limited_reports_exactly_where_the_limit_was_crossed() {
        tauri::async_runtime::block_on(async {
            let exact = vec![b'a'; 16];
            let mut reader = &exact[..];
            let (bytes, truncated) = read_limited(&mut reader, 16)
                .await
                .expect("a short read succeeds");
            assert_eq!(bytes, exact);
            assert!(!truncated, "16 bytes is not more than a 16 byte limit");

            let longer = vec![b'b'; 17];
            let mut reader = &longer[..];
            let (bytes, truncated) = read_limited(&mut reader, 16)
                .await
                .expect("a clipped read succeeds");
            assert_eq!(bytes.len(), 16, "the buffer is clipped to the limit");
            assert!(bytes.iter().all(|byte| *byte == b'b'));
            assert!(truncated, "17 bytes is more than a 16 byte limit");

            let empty: Vec<u8> = Vec::new();
            let mut reader = &empty[..];
            let (bytes, truncated) = read_limited(&mut reader, 0)
                .await
                .expect("an empty read succeeds");
            assert!(bytes.is_empty());
            assert!(!truncated);

            let one = vec![b'c'];
            let mut reader = &one[..];
            let (bytes, truncated) = read_limited(&mut reader, 0)
                .await
                .expect("a zero-limit read succeeds");
            assert!(bytes.is_empty());
            assert!(truncated, "any output at all exceeds a zero limit");
        });
    }

    #[test]
    fn utf8_bom_is_stripped_from_pipes_json_and_stdout() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = write(
            &dir,
            "\u{feff}[{\"id\":\"bom-pipe\",\"name\":\"BOM\",\"command\":\"python\"}]",
        );
        let pipes = load_pipes(&path);
        assert_eq!(pipes.len(), 1);
        assert_eq!(pipes[0].id, "bom-pipe");

        let out = decode_output("bom-pipe", "\u{feff}第一行\r\n第二行".as_bytes())
            .expect("stdout decodes cleanly");
        assert_eq!(out, "第一行\n第二行");
    }

    #[test]
    fn exiting_pipe_does_not_hang_if_a_grandchild_inherits_stdout() {
        tauri::async_runtime::block_on(async {
            let dir = tempfile::tempdir().expect("a temporary directory");
            let script = dir.path().join("grandchild.cmd");
            fs::write(
                &script,
                "@echo off\r\nstart /b \"\" cmd /c \"ping -n 7 127.0.0.1 >nul\"\r\necho done\r\n",
            )
            .expect("write test batch script");
            let config = PipeConfig {
                id: "grandchild".into(),
                name: "grandchild".into(),
                command: "cmd".into(),
                args: vec!["/c".into(), script.to_string_lossy().into_owned()],
                timeout_ms: 10_000,
                formats: vec!["txt".into()],
            };
            let started = std::time::Instant::now();
            let result = execute(&config, String::new()).await;
            let elapsed = started.elapsed();
            assert!(
                elapsed >= Duration::from_millis(200),
                "expected grandchild to hold stdout open through grace period, took only {elapsed:?}"
            );
            assert!(
                elapsed < Duration::from_secs(3),
                "execute waited {elapsed:?} on inherited grandchild handles"
            );
            assert_eq!(result.expect("pipe succeeds").trim(), "done");
        });
    }
}
