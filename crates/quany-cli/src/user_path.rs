//! Update the current user's `HKCU\Environment\Path` during NSIS install and uninstall without
//! spawning `powershell.exe -ExecutionPolicy Bypass`.

use std::{env, ffi::OsString, io};
use winreg::{
    enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ},
    RegKey, RegValue,
};

const MAX_PATH_CHARS: usize = 32_767;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathAction {
    Install,
    Uninstall,
}

/// Expand `%VAR%` tokens using the current process environment (case-insensitive on Windows).
fn expand_env(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push('%');
            out.push_str(after);
            return out;
        };
        let name = &after[..end];
        if !name.is_empty() {
            if let Ok(value) = env::var(name) {
                out.push_str(&value);
            } else {
                out.push('%');
                out.push_str(name);
                out.push('%');
            }
        } else {
            out.push_str("%%");
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn normalize_segment(segment: &str) -> String {
    let trimmed = segment.trim().trim_matches('"');
    let expanded = expand_env(trimmed);
    expanded.trim_end_matches(['\\', '/']).to_ascii_lowercase()
}

/// Compute the updated `Path` string, or `Ok(None)` when no registry write is needed.
fn compute_updated_path(
    raw: &str,
    bin: &str,
    action: PathAction,
) -> Result<Option<String>, String> {
    let target = normalize_segment(bin);
    if target.is_empty() {
        return Err("Empty bin directory".to_owned());
    }
    let parts: Vec<&str> = if raw.is_empty() {
        Vec::new()
    } else {
        raw.split(';').collect()
    };
    let kept: Vec<&str> = parts
        .iter()
        .copied()
        .filter(|part| normalize_segment(part) != target)
        .collect();
    match action {
        PathAction::Install => {
            if kept.len() < parts.len() {
                return Ok(None);
            }
            let next = if raw.is_empty() || raw.ends_with(';') {
                format!("{raw}{bin}")
            } else {
                format!("{raw};{bin}")
            };
            if next.encode_utf16().count() >= MAX_PATH_CHARS {
                return Err("User PATH is too long to append QuanY.".to_owned());
            }
            Ok(Some(next))
        }
        PathAction::Uninstall => {
            if kept.len() == parts.len() {
                return Ok(None);
            }
            Ok(Some(kept.join(";")))
        }
    }
}

fn decode_reg_string(value: &RegValue<'_>) -> String {
    let (chunks, _) = value.bytes.as_chunks::<2>();
    if chunks.is_empty() {
        return String::new();
    }
    let mut units: Vec<u16> = chunks.iter().copied().map(u16::from_le_bytes).collect();
    while units.last() == Some(&0) {
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

fn encode_reg_expand_sz(text: &str) -> RegValue<'static> {
    let mut bytes = Vec::with_capacity((text.len() + 1) * 2);
    for unit in text.encode_utf16().chain(std::iter::once(0)) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    RegValue {
        bytes: bytes.into(),
        vtype: REG_EXPAND_SZ,
    }
}

pub fn run(args: &[OsString]) -> Result<(), String> {
    if args.len() != 2 {
        return Err("Usage: quany _user-path <install|uninstall> <bin-dir>".to_owned());
    }
    let action = match args[0].to_string_lossy().as_ref() {
        "install" => PathAction::Install,
        "uninstall" => PathAction::Uninstall,
        other => return Err(format!("Unknown _user-path action: {other}")),
    };
    let bin = args[1]
        .to_str()
        .ok_or_else(|| "Bin directory must be valid UTF-8".to_owned())?;

    let env_key = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey_with_flags("Environment", KEY_READ | KEY_SET_VALUE)
        .map_err(|error| error.to_string())?
        .0;
    let current = match env_key.get_raw_value("Path") {
        Ok(raw) => decode_reg_string(&raw),
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.to_string()),
    };
    let Some(updated) = compute_updated_path(&current, bin, action)? else {
        return Ok(());
    };
    env_key
        .set_raw_value("Path", &encode_reg_expand_sz(&updated))
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_appends_once_and_ignores_case_quotes_and_trailing_slashes() {
        assert_eq!(
            compute_updated_path(
                "",
                r"C:\Users\me\AppData\Local\泉涌\bin",
                PathAction::Install
            ),
            Ok(Some(r"C:\Users\me\AppData\Local\泉涌\bin".to_owned()))
        );
        assert_eq!(
            compute_updated_path(
                r"%USERPROFILE%\.cargo\bin",
                r"C:\Users\me\AppData\Local\泉涌\bin",
                PathAction::Install,
            ),
            Ok(Some(
                r"%USERPROFILE%\.cargo\bin;C:\Users\me\AppData\Local\泉涌\bin".to_owned()
            ))
        );
        assert_eq!(
            compute_updated_path(
                r"%USERPROFILE%\.cargo\bin;",
                r"C:\Users\me\AppData\Local\泉涌\bin",
                PathAction::Install,
            ),
            Ok(Some(
                r"%USERPROFILE%\.cargo\bin;C:\Users\me\AppData\Local\泉涌\bin".to_owned()
            ))
        );
        assert_eq!(
            compute_updated_path(
                r#""c:\users\me\appdata\local\泉涌\bin\""#,
                r"C:\Users\me\AppData\Local\泉涌\bin",
                PathAction::Install,
            ),
            Ok(None)
        );
    }

    #[test]
    fn uninstall_removes_matching_entry_and_preserves_unexpanded_vars() {
        assert_eq!(
            compute_updated_path(
                r"%USERPROFILE%\.cargo\bin;C:\Users\me\AppData\Local\泉涌\bin\;C:\Tools",
                r"C:\Users\me\AppData\Local\泉涌\bin",
                PathAction::Uninstall,
            ),
            Ok(Some(r"%USERPROFILE%\.cargo\bin;C:\Tools".to_owned()))
        );
        assert_eq!(
            compute_updated_path(
                r"%USERPROFILE%\.cargo\bin",
                r"C:\Users\me\AppData\Local\泉涌\bin",
                PathAction::Uninstall,
            ),
            Ok(None)
        );
    }

    #[test]
    fn reg_expand_sz_round_trips_cjk_paths() {
        let original = r"%USERPROFILE%\bin;C:\Users\wzx\AppData\Local\泉涌\bin";
        let encoded = encode_reg_expand_sz(original);
        assert_eq!(encoded.vtype, REG_EXPAND_SZ);
        assert_eq!(decode_reg_string(&encoded), original);
    }
}
