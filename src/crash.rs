//! Crash diagnostics: a panic hook and non-panicking file logger for `#![windows_subsystem = "windows"]`.
//!
//! Because Windows GUI builds suppress standard error, any panic or fatal frontend crash is
//! written to `crash.log` inside the active profile's `data_dir` (falling back to the system temp
//! directory before `data_dir` is resolved). Nothing in this module ever panics or uses `unsafe`.

use std::{
    backtrace::Backtrace,
    fs::{self, File, OpenOptions},
    io::Write,
    panic::PanicHookInfo,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

const CRASH_LOG_FILE: &str = "crash.log";
const FALLBACK_LOG_FILE: &str = "quany-crash.log";
const MAX_LOG_BYTES: u64 = 512 * 1024;

static LOG_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static LOG_LOCK: Mutex<()> = Mutex::new(());

fn log_path_cell() -> &'static Mutex<Option<PathBuf>> {
    LOG_PATH.get_or_init(|| Mutex::new(None))
}

/// Point the crash logger at `data_dir/crash.log` once the runtime profile has been resolved.
pub fn set_log_dir(data_dir: &Path) {
    let mut guard = log_path_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = Some(data_dir.join(CRASH_LOG_FILE));
}

fn current_log_path() -> PathBuf {
    let configured = log_path_cell()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    configured.unwrap_or_else(|| std::env::temp_dir().join(FALLBACK_LOG_FILE))
}

/// Install a process-wide panic hook that writes thread, payload, location and backtrace to disk
/// and stderr without ever panicking itself.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let entry = format_panic_entry(info, SystemTime::now());
        eprintln!("{entry}");
        let path = current_log_path();
        append_entry(&path, &entry);
        previous(info);
    }));
}

pub fn record_frontend_crash(window_id: &str, message: &str) {
    let entry = format_frontend_entry("FRONTEND CRASH", window_id, message, SystemTime::now());
    eprintln!("{entry}");
    let path = current_log_path();
    append_entry(&path, &entry);
}

pub fn record_frontend_error(window_id: &str, message: &str) {
    let entry = format_frontend_entry("FRONTEND ERROR", window_id, message, SystemTime::now());
    eprintln!("{entry}");
    let path = current_log_path();
    append_entry(&path, &entry);
}

fn format_frontend_entry(kind: &str, window_id: &str, message: &str, now: SystemTime) -> String {
    let ts = format_timestamp(now);
    format!("[{ts}] [{kind}] window={window_id}\n{message}\n---\n")
}

fn panic_payload(info: &PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_owned()
    }
}

fn format_panic_entry(info: &PanicHookInfo<'_>, now: SystemTime) -> String {
    let ts = format_timestamp(now);
    let current = std::thread::current();
    let thread = current.name().unwrap_or("unnamed");
    let location = info.location().map_or_else(
        || "unknown location".to_owned(),
        |loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()),
    );
    let payload = panic_payload(info);
    let backtrace = Backtrace::force_capture();
    format!(
        "[{ts}] [RUST PANIC] thread={thread} location={location}\npayload: {payload}\nbacktrace:\n{backtrace}\n---\n"
    )
}

fn append_entry(path: &Path, entry: &str) {
    let _guard = LOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() >= MAX_LOG_BYTES {
            let old = path.with_extension("log.old");
            let _ = fs::remove_file(&old);
            let _ = fs::rename(path, &old);
        }
    }
    if let Ok(mut file) = open_append(path) {
        let _ = file.write_all(entry.as_bytes());
        let _ = file.flush();
    }
}

fn open_append(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

/// Format a `SystemTime` as `YYYY-MM-DDTHH:MM:SSZ` using pure integer arithmetic.
fn format_timestamp(now: SystemTime) -> String {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's civil-from-days algorithm (UTC).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn format_timestamp_produces_iso_utc() {
        assert_eq!(format_timestamp(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        let sample = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(format_timestamp(sample), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn append_entry_writes_and_rotates_oversized_log() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let log_path = dir.path().join(CRASH_LOG_FILE);
        let entry = format_frontend_entry("FRONTEND CRASH", "editor-1", "boom", UNIX_EPOCH);
        append_entry(&log_path, &entry);
        let contents = fs::read_to_string(&log_path)?;
        assert!(contents.contains("[FRONTEND CRASH] window=editor-1"));
        assert!(contents.contains("boom"));

        // Exceed MAX_LOG_BYTES to verify non-panicking rotation.
        let big = "x".repeat(MAX_LOG_BYTES as usize + 10);
        fs::write(&log_path, big)?;
        append_entry(&log_path, "after-rotation\n");
        assert!(log_path.with_extension("log.old").is_file());
        assert_eq!(fs::read_to_string(&log_path)?, "after-rotation\n");
        Ok(())
    }
}
