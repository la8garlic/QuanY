use super::{Ipc, PipeConfig};
use std::{process::Stdio, sync::OnceLock, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    sync::{Notify, Semaphore},
};

/// Output caps: a tool that prints a novel must not pin memory for the whole run.
const STDOUT_LIMIT: usize = 2 * 1024 * 1024;
const STDERR_LIMIT: usize = 64 * 1024;
/// `CREATE_NO_WINDOW`: without it a console tool such as `python` flashes a black window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;
/// How much of a failing tool's first stderr line is worth showing.
const FAILURE_LIMIT: usize = 200;
const PIPE_CONCURRENCY: usize = 4;
static PIPE_SEMAPHORE: OnceLock<Semaphore> = OnceLock::new();

/// Feed a selection to a pipe on stdin and hand back what it wrote on stdout.
pub(super) async fn execute(config: &PipeConfig, input: String) -> Ipc<String> {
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

pub(super) fn decode_output(name: &str, out: &[u8]) -> Ipc<String> {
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
pub(super) async fn read_limited<R: AsyncRead + Unpin>(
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
pub(super) fn clip(text: &str, limit: usize) -> String {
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
pub(super) fn failure(name: &str, code: Option<i32>, stderr: &[u8]) -> String {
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
