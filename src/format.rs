use crate::{error::Result, language::tr};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize)]
pub enum DocumentFormat {
    #[default]
    #[serde(rename = "txt")]
    PlainText,
    #[serde(rename = "md")]
    Markdown,
}

impl DocumentFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::PlainText => "txt",
            Self::Markdown => "md",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::PlainText => tr("纯文本", "Plain text"),
            Self::Markdown => tr("Markdown 文档", "Markdown"),
        }
    }
}

const ENABLED: [DocumentFormat; 2] = [DocumentFormat::PlainText, DocumentFormat::Markdown];

pub fn from_path(path: &Path) -> Option<DocumentFormat> {
    let extension = path.extension()?;
    ENABLED
        .into_iter()
        .find(|format| extension.eq_ignore_ascii_case(format.extension()))
}

pub fn is_supported_path(path: &Path) -> bool {
    from_path(path).is_some()
}

pub fn default_extension() -> &'static str {
    DocumentFormat::PlainText.extension()
}

type DialogFilter = (&'static str, &'static [&'static str]);

fn format_filter(format: DocumentFormat) -> DialogFilter {
    let extensions: &[_] = match format {
        DocumentFormat::PlainText => &["txt"],
        DocumentFormat::Markdown => &["md"],
    };
    (format.label(), extensions)
}

pub fn open_dialog_filters() -> [DialogFilter; 3] {
    [
        (
            tr("所有支持文档", "All supported documents"),
            &["txt", "md"],
        ),
        format_filter(DocumentFormat::PlainText),
        format_filter(DocumentFormat::Markdown),
    ]
}

pub fn save_dialog_filters(preferred: DocumentFormat) -> [DialogFilter; 2] {
    let other = match preferred {
        DocumentFormat::PlainText => DocumentFormat::Markdown,
        DocumentFormat::Markdown => DocumentFormat::PlainText,
    };
    [format_filter(preferred), format_filter(other)]
}

pub fn ensure_supported_extension(path: &Path) -> Result<()> {
    if !is_supported_path(path) {
        return Err(format!(
            "{} {}",
            tr("不支持此文件格式：", "Unsupported document format:"),
            path.display()
        )
        .into());
    }
    Ok(())
}

/// A name Windows refuses to create, whatever its extension: `CON`, `NUL`, `COM1`, `LPT9`, …
fn reserved_device(input: &str) -> bool {
    let device = input
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].into_iter().any(|prefix| {
        device.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

/// Characters and shapes Windows rejects in any path component.
fn valid_component(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|ch| ch.is_control() || r#"<>:"/\|?*"#.contains(ch))
        && name.encode_utf16().count() <= 64
}

pub fn validate_filename(input: &str, fallback_ext: &str) -> Result<String> {
    let path = Path::new(input);
    let has_explicit_extension = path.extension().is_some_and(|ext| {
        is_supported_path(path)
            || ext
                .to_str()
                .is_some_and(|ext| ext.len() >= 2 && ext.bytes().all(|b| b.is_ascii_alphabetic()))
    });
    let name = if has_explicit_extension {
        input.to_owned()
    } else {
        format!("{input}.{fallback_ext}")
    };
    if reserved_device(input) || !valid_component(input) || !valid_component(&name) {
        return Err(tr(
            "文件名无效或超过 64 个 UTF-16 码元。",
            "Invalid filename or longer than 64 UTF-16 code units.",
        )
        .into());
    }
    ensure_supported_extension(Path::new(&name))?;
    Ok(name)
}

/// Validate a folder name: the same component rules as a file name, but without an extension
/// and without the supported-extension check.
pub fn validate_directory_name(input: &str) -> Result<String> {
    if reserved_device(input) || !valid_component(input) {
        return Err(tr(
            "目录名无效或超过 64 个 UTF-16 码元。",
            "Invalid folder name or longer than 64 UTF-16 code units.",
        )
        .into());
    }
    Ok(input.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_and_windows_names() {
        assert_eq!(
            from_path(Path::new("卷一.TxT")),
            Some(DocumentFormat::PlainText)
        );
        assert_eq!(
            from_path(Path::new("卷一.MD")),
            Some(DocumentFormat::Markdown)
        );
        assert!(is_supported_path(Path::new("卷一.md")));
        assert!(!is_supported_path(Path::new("卷一.exe")));
        assert!(!is_supported_path(Path::new("卷一.pdf")));
        assert!(!is_supported_path(Path::new("卷一")));
        assert_eq!(default_extension(), "txt");
        assert_eq!(
            validate_filename("卷一", default_extension()).expect("name"),
            "卷一.txt"
        );
        assert_eq!(
            validate_filename("卷一.md", default_extension()).expect("name"),
            "卷一.md"
        );
        assert_eq!(
            validate_filename("v2.0", default_extension()).expect("v2.0"),
            "v2.0.txt"
        );
        assert_eq!(validate_filename("1.2.3", "md").expect("1.2.3"), "1.2.3.md");
        assert_eq!(
            validate_filename("draft.v2", default_extension()).expect("draft.v2"),
            "draft.v2.txt"
        );
        assert_eq!(
            validate_filename("第1.2章", default_extension()).expect("第1.2章"),
            "第1.2章.txt"
        );
        assert_eq!(
            validate_filename("v2.0.md", default_extension()).expect("v2.0.md"),
            "v2.0.md"
        );
        for name in [
            "", ".", "a.", "a ", "a/b", "a\\b", "a:b", "a\u{7f}", "a?.txt", "con.txt", "PRN",
            "aux", "NUL", "COM1", "LPT9", "COM¹", "con .txt", "a.exe", "a.pdf",
        ] {
            assert!(
                validate_filename(name, default_extension()).is_err(),
                "{name}"
            );
        }
        assert!(validate_filename(&"a".repeat(60), default_extension()).is_ok());
        assert!(validate_filename(&"a".repeat(61), default_extension()).is_err());
    }

    #[test]
    fn folder_names_reject_device_names_and_illegal_characters() {
        assert_eq!(validate_directory_name("第一卷").expect("folder"), "第一卷");
        assert!(validate_directory_name("notes.draft").is_ok());
        for name in [
            "", ".", "a.", "a ", "a/b", "a\\b", "a:b", "a?", "con", "NUL", "COM1", "LPT9",
            "con.dir", "a\u{7f}",
        ] {
            assert!(validate_directory_name(name).is_err(), "{name:?}");
        }
        assert!(validate_directory_name(&"a".repeat(64)).is_ok());
        assert!(validate_directory_name(&"a".repeat(65)).is_err());
    }

    #[test]
    fn open_filters_offer_combined_and_per_format_entries() {
        let filters = open_dialog_filters();
        assert_eq!(filters.len(), 3);
        assert_eq!(filters[0].1, ["txt", "md"]);
        assert_eq!(filters[1].1, ["txt"]);
        assert_eq!(filters[2].1, ["md"]);
    }

    #[test]
    fn save_filters_offer_single_formats_preferred_first() {
        let extensions = |format| save_dialog_filters(format).map(|(_, ext)| ext);
        assert_eq!(
            extensions(DocumentFormat::Markdown),
            [&["md"][..], &["txt"][..]]
        );
        assert_eq!(
            extensions(DocumentFormat::PlainText),
            [&["txt"][..], &["md"][..]]
        );
    }
}
