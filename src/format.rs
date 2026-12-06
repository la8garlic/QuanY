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

pub fn validate_filename(input: &str, fallback_ext: &str) -> Result<String> {
    let valid = |name: &str| {
        !name.is_empty()
            && !name.ends_with(['.', ' '])
            && !name
                .chars()
                .any(|ch| ch.is_control() || r#"<>:"/\|?*"#.contains(ch))
            && name.encode_utf16().count() <= 64
    };
    let device = input
        .split('.')
        .next()
        .expect("split always yields one part")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let reserved = matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].into_iter().any(|prefix| {
        device.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    let path = Path::new(input);
    let name = if path.extension().is_none() {
        format!("{input}.{fallback_ext}")
    } else {
        input.to_owned()
    };
    if reserved || !valid(input) || !valid(&name) {
        return Err(tr(
            "文件名无效或超过 64 个 UTF-16 码元。",
            "Invalid filename or longer than 64 UTF-16 code units.",
        )
        .into());
    }
    ensure_supported_extension(Path::new(&name))?;
    Ok(name)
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
