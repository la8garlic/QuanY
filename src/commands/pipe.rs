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
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tauri::{AppHandle, Manager, WebviewWindow};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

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
/// How much of a failing tool's first stderr line is worth showing.
const FAILURE_LIMIT: usize = 200;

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

/// A row exactly as it is written in the file, before any validation.
#[derive(Deserialize)]
struct RawPipe {
    id: String,
    name: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    formats: Option<Vec<String>>,
}

fn pipes_path(app: &AppHandle) -> PathBuf {
    app.state::<RuntimeProfile>().data_dir.join("pipes.json")
}

/// Read and validate `pipes.json`. A missing, empty or unreadable file simply means "no pipes";
/// an invalid row is skipped with a note on stderr and never fails the whole load.
pub fn load_pipes(path: &Path) -> Vec<PipeConfig> {
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    // One byte past the cap is read on purpose: it is how an oversized file is detected
    // without ever buffering more than `CONFIG_LIMIT + 1` bytes.
    let mut text = String::new();
    if file
        .take((CONFIG_LIMIT + 1) as u64)
        .read_to_string(&mut text)
        .is_err()
    {
        eprintln!("pipes.json could not be read; no external pipe is available");
        return Vec::new();
    }
    if text.len() > CONFIG_LIMIT {
        eprintln!("pipes.json is larger than {CONFIG_LIMIT} bytes; no external pipe is available");
        return Vec::new();
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if text.trim().is_empty() {
        return Vec::new();
    }
    let rows = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Array(rows)) => rows,
        Ok(_) => {
            eprintln!("pipes.json is not a JSON array; no external pipe is available");
            return Vec::new();
        }
        Err(error) => {
            eprintln!("pipes.json could not be parsed ({error}); no external pipe is available");
            return Vec::new();
        }
    };
    let mut pipes: Vec<PipeConfig> = Vec::new();
    for row in rows {
        if pipes.len() == MAX_PIPES {
            eprintln!("pipes.json holds more than {MAX_PIPES} pipes; the rest are ignored");
            break;
        }
        let raw: RawPipe = match serde_json::from_value(row) {
            Ok(raw) => raw,
            Err(error) => {
                eprintln!("Skipping an unreadable pipe entry: {error}");
                continue;
            }
        };
        if let Some(pipe) = validate_pipe(raw, &pipes) {
            pipes.push(pipe);
        }
    }
    pipes
}

/// Turn one raw row into a pipe, or reject it with a note on stderr.
fn validate_pipe(raw: RawPipe, taken: &[PipeConfig]) -> Option<PipeConfig> {
    let id = raw.id.trim();
    if !valid_source(id) {
        eprintln!("Skipping a pipe whose id is not a slug: {:?}", raw.id);
        return None;
    }
    if taken.iter().any(|pipe| pipe.id == id) {
        eprintln!("Skipping the duplicate pipe id {id}");
        return None;
    }
    let name = raw.name.trim();
    if name.is_empty() || name.chars().count() > NAME_LIMIT {
        eprintln!(
            "Skipping the pipe {id}: its name is empty or longer than {NAME_LIMIT} characters"
        );
        return None;
    }
    let command = raw.command.trim();
    if command.is_empty() {
        eprintln!("Skipping the pipe {id}: it names no command");
        return None;
    }
    Some(PipeConfig {
        id: id.to_owned(),
        name: name.to_owned(),
        command: command.to_owned(),
        args: raw.args,
        timeout_ms: raw
            .timeout_ms
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS),
        formats: formats_of(raw.formats),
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
pub fn list_external_pipes(app: AppHandle, window: WebviewWindow) -> Ipc<Vec<PipeSummary>> {
    windows::require_editor(&window)?;
    Ok(load_pipes(&pipes_path(&app))
        .into_iter()
        .map(|pipe| PipeSummary {
            id: pipe.id,
            name: pipe.name,
            formats: pipe.formats,
        })
        .collect())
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
    let config = load_pipes(&pipes_path(&app))
        .into_iter()
        .find(|pipe| pipe.id == pipe_id)
        .ok_or_else(|| format!("No external pipe is named {pipe_id}"))?;
    execute(&config, input).await
}

/// Feed a selection to a pipe on stdin and hand back what it wrote on stdout.
async fn execute(config: &PipeConfig, input: String) -> Ipc<String> {
    let mut command = tokio::process::Command::new(&config.command);
    command
        .args(&config.args)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // A console tool would otherwise flash a black window for the length of the run.
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start the pipe {}: {error}", config.name))?;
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
    let out_shared = out_buf.clone();
    let err_shared = err_buf.clone();
    let mut out = tauri::async_runtime::spawn(async move {
        read_limited_into(&mut stdout, STDOUT_LIMIT, out_shared).await;
    });
    let mut err = tauri::async_runtime::spawn(async move {
        read_limited_into(&mut stderr, STDERR_LIMIT, err_shared).await;
    });

    // The handles are awaited by reference so that a timeout leaves them ours to abort.
    let collected = tokio::time::timeout(Duration::from_millis(config.timeout_ms), async {
        let status = child.wait().await;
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
        status
    })
    .await;
    let status = match collected {
        Ok(status) => status,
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
    let status = status.map_err(|error| format!("The pipe {} failed: {error}", config.name))?;
    let (out, out_truncated, out_error) = out_buf.lock().expect("pipe stdout buffer").take();
    let (err, _err_truncated, err_error) = err_buf.lock().expect("pipe stderr buffer").take();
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
) {
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => return,
            Ok(n) => {
                let mut guard = shared.lock().expect("pipe read buffer poisoned");
                let remaining = (limit + 1).saturating_sub(guard.bytes.len());
                let take = n.min(remaining);
                guard.bytes.extend_from_slice(&chunk[..take]);
                if guard.bytes.len() > limit {
                    guard.bytes.truncate(limit);
                    guard.truncated = true;
                    return;
                }
            }
            Err(error) => {
                shared.lock().expect("pipe read buffer poisoned").error = Some(error.to_string());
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
    read_limited_into(reader, limit, shared.clone()).await;
    let (bytes, truncated, error) = shared.lock().expect("pipe read buffer poisoned").take();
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
