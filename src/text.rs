//! WebView 编辑统一使用 LF；写回文件时沿用原编码和换行约定。
use crate::error::Result;
use crate::language::tr;
use std::borrow::Cow;
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Encoding {
    #[serde(rename = "utf-8")]
    Utf8,
    #[serde(rename = "utf-8-bom")]
    Utf8Bom,
    #[serde(rename = "utf-16-le")]
    Utf16Le,
    #[serde(rename = "utf-16-be")]
    Utf16Be,
    Gb18030,
}

impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Gb18030 => "GB18030",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf8Bom => "utf-8-bom",
            Self::Utf16Le => "utf-16-le",
            Self::Utf16Be => "utf-16-be",
            Self::Gb18030 => "gb18030",
        }
    }

    pub fn from_str(name: &str) -> Result<Self> {
        Ok(match name {
            "utf-8" => Self::Utf8,
            "utf-8-bom" => Self::Utf8Bom,
            "utf-16-le" => Self::Utf16Le,
            "utf-16-be" => Self::Utf16Be,
            "gb18030" => Self::Gb18030,
            _ => return Err(format!("Unknown stored encoding: {name}").into()),
        })
    }

    pub fn is_utf8(self) -> bool {
        self == Self::Utf8
    }
}

pub struct Text {
    pub body: String,
    pub encoding: Encoding,
    newline: Ending,
    mixed: Vec<Ending>,
}

#[derive(Clone, Copy, PartialEq)]
enum Ending {
    Lf,
    Cr,
    CrLf,
}

impl Ending {
    fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Cr => "\r",
            Self::CrLf => "\r\n",
        }
    }
}

impl Text {
    /// Decode text for read-only searches, borrowing normalized UTF-8 when possible.
    pub fn decode_for_search(raw: &[u8]) -> Result<Cow<'_, str>> {
        let utf8 = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
        if let Ok(text) = std::str::from_utf8(utf8) {
            if !text.contains('\r') {
                return Ok(Cow::Borrowed(text));
            }
            let mut normalized = String::with_capacity(text.len());
            let mut chars = text.chars().peekable();
            while let Some(ch) = chars.next() {
                if ch == '\r' {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    normalized.push('\n');
                } else {
                    normalized.push(ch);
                }
            }
            return Ok(Cow::Owned(normalized));
        }
        Ok(Cow::Owned(Text::read(raw)?.body))
    }

    pub fn read(raw: &[u8]) -> Result<Self> {
        let unsupported = || {
            tr(
                "不支持此文件编码，请使用 UTF-8、带 BOM 的 UTF-16 或 GB18030。",
                "Unsupported encoding. Use UTF-8, UTF-16 with a BOM, or GB18030.",
            )
        };
        let null = || {
            tr(
                "文件含空字符，请选择纯文本文件。",
                "The file contains null characters. Choose a plain-text file.",
            )
        };
        let (encoding, text) = if let Some(data) = raw.strip_prefix(b"\xef\xbb\xbf") {
            (
                Encoding::Utf8Bom,
                std::str::from_utf8(data)
                    .map_err(|_| unsupported())?
                    .to_owned(),
            )
        } else if raw.starts_with(&[0xff, 0xfe]) || raw.starts_with(&[0xfe, 0xff]) {
            let le = raw[0] == 0xff;
            let (pairs, rest) = raw[2..].as_chunks::<2>();
            if !rest.is_empty() {
                return Err(tr(
                    "UTF-16 文件末尾不完整。",
                    "Incomplete UTF-16 character at the end of the file.",
                )
                .into());
            }
            let units: Vec<_> = pairs
                .iter()
                .copied()
                .map(if le {
                    u16::from_le_bytes
                } else {
                    u16::from_be_bytes
                })
                .collect();
            (
                if le {
                    Encoding::Utf16Le
                } else {
                    Encoding::Utf16Be
                },
                String::from_utf16(&units)?,
            )
        } else if let Ok(text) = std::str::from_utf8(raw) {
            (Encoding::Utf8, text.to_owned())
        } else {
            if raw.contains(&0) {
                return Err(null().into());
            }
            let text = encoding_rs::GB18030
                .decode_without_bom_handling_and_without_replacement(raw)
                .ok_or_else(unsupported)?;
            (Encoding::Gb18030, text.into_owned())
        };
        Self::from_decoded(encoding, text)
    }

    /// Decode bytes known to be plain UTF-8 without interpreting a leading `\u{feff}` as a BOM.
    pub fn read_utf8(raw: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(raw)
            .map_err(|_| {
                tr(
                    "不支持此文件编码，请使用 UTF-8、带 BOM 的 UTF-16 或 GB18030。",
                    "Unsupported encoding. Use UTF-8, UTF-16 with a BOM, or GB18030.",
                )
            })?
            .to_owned();
        Self::from_decoded(Encoding::Utf8, text)
    }

    fn from_decoded(encoding: Encoding, text: String) -> Result<Self> {
        if text.contains('\0') {
            return Err(tr(
                "文件含空字符，请选择纯文本文件。",
                "The file contains null characters. Choose a plain-text file.",
            )
            .into());
        }
        let mut breaks = text.match_indices(['\r', '\n']).peekable();
        let mut newline = Ending::CrLf;
        let mut mixed = Vec::new();
        let mut line = 0;
        while let Some((at, ch)) = breaks.next() {
            let ending = if ch == "\n" {
                Ending::Lf
            } else if breaks.next_if_eq(&(at + 1, "\n")).is_some() {
                Ending::CrLf
            } else {
                Ending::Cr
            };
            if line == 0 {
                newline = ending;
            }
            if mixed.is_empty() && ending != newline {
                mixed.resize(line, newline);
            }
            if !mixed.is_empty() {
                mixed.push(ending);
            }
            line += 1;
        }
        // `mixed.is_empty()` with an `Lf` first ending means no `\r` survived the scan above,
        // so the decoded buffer is already the LF body: reuse it instead of scanning and
        // allocating twice more.
        let body = if mixed.is_empty() && newline == Ending::Lf {
            text
        } else {
            text.replace("\r\n", "\n").replace('\r', "\n")
        };
        Ok(Self {
            body,
            encoding,
            newline,
            mixed,
        })
    }

    // 用未改动的行对齐新旧稿；替换沿用旧行的分隔符，插入沿用相邻行。
    fn restore_endings<'a>(&self, body: &'a str) -> Cow<'a, str> {
        if self.mixed.is_empty() {
            // A pure-LF document needs no separator rewriting at all.
            return if self.newline == Ending::Lf {
                Cow::Borrowed(body)
            } else {
                Cow::Owned(body.replace('\n', self.newline.as_str()))
            };
        }
        let old: Vec<_> = self.body.split('\n').collect();
        let new: Vec<_> = body.split('\n').collect();
        let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let suffix = old[prefix..]
            .iter()
            .rev()
            .zip(new[prefix..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let mut positions: HashMap<&str, Vec<usize>> = HashMap::new();
        for (offset, line) in old[prefix..old.len() - suffix].iter().enumerate() {
            positions.entry(line).or_default().push(prefix + offset);
        }
        let mut endings = vec![None; new.len()];
        let mut old_line = 0;
        let mut new_line = 0;
        // 最后的哨兵使末尾的替换段与中间的替换段走同一条路径。
        for i in 0..=new.len() {
            let anchor = if i == new.len() {
                Some(old.len())
            } else if i < prefix {
                Some(i)
            } else if i >= new.len() - suffix {
                Some(old.len() - (new.len() - i))
            } else {
                positions
                    .get(new[i])
                    .and_then(|indices| indices.get(indices.partition_point(|&n| n < old_line)))
                    .copied()
            };
            let Some(stop) = anchor else { continue };
            for (slot, source) in endings[new_line..i].iter_mut().zip(old_line..stop) {
                *slot = self.mixed.get(source).copied();
            }
            if i < new.len() {
                endings[i] = self.mixed.get(stop).copied();
            }
            old_line = stop + 1;
            new_line = i + 1;
        }
        let mut result = String::with_capacity(body.len());
        let mut nearby = self.newline;
        for (i, line) in new.iter().enumerate() {
            result.push_str(line);
            if i + 1 < new.len() {
                nearby = endings[i].unwrap_or(nearby);
                result.push_str(nearby.as_str());
            }
        }
        Cow::Owned(result)
    }

    pub fn encode(&self, body: &str) -> Result<Vec<u8>> {
        let text = self.restore_endings(body);
        Ok(match self.encoding {
            Encoding::Utf8 => text.into_owned().into_bytes(),
            Encoding::Utf8Bom => {
                let mut bytes = Vec::with_capacity(3 + text.len());
                bytes.extend_from_slice(b"\xef\xbb\xbf");
                bytes.extend_from_slice(text.as_bytes());
                bytes
            }
            Encoding::Utf16Le | Encoding::Utf16Be => {
                let mut bytes = Vec::with_capacity(2 + text.len() * 2);
                let (bom, little_endian) = if self.encoding == Encoding::Utf16Le {
                    (&[0xff, 0xfe][..], true)
                } else {
                    (&[0xfe, 0xff][..], false)
                };
                bytes.extend_from_slice(bom);
                for unit in text.encode_utf16() {
                    if little_endian {
                        bytes.extend_from_slice(&unit.to_le_bytes());
                    } else {
                        bytes.extend_from_slice(&unit.to_be_bytes());
                    }
                }
                bytes
            }
            Encoding::Gb18030 => {
                let (bytes, _, had_errors) = encoding_rs::GB18030.encode(&text);
                if had_errors
                    || encoding_rs::GB18030
                        .decode_without_bom_handling_and_without_replacement(&bytes)
                        .as_deref()
                        != Some(&*text)
                {
                    return Err(tr(
                        "GB18030 无法无损保存这些字符，请转为 UTF-8。",
                        "GB18030 cannot preserve these characters. Convert the file to UTF-8.",
                    )
                    .into());
                }
                bytes.into_owned()
            }
        })
    }

    pub fn encode_utf8(&self, body: &str) -> Vec<u8> {
        self.restore_endings(body).into_owned().into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings_round_trip() -> Result<()> {
        for (encoding, raw) in [
            (Encoding::Utf8, "中文\n".as_bytes()),
            (Encoding::Utf8Bom, b"\xef\xbb\xbf\xe4\xb8\xad\xe6\x96\x87\n"),
            (Encoding::Utf16Le, b"\xff\xfe\x2d\x4e\x87\x65\n\0"),
            (Encoding::Utf16Be, b"\xfe\xff\x4e\x2d\x65\x87\0\n"),
            (Encoding::Gb18030, b"\xd6\xd0\xce\xc4\n"),
        ] {
            let text = Text::read(raw)?;
            assert_eq!(text.encoding, encoding);
            assert_eq!(text.body, "中文\n");
            assert_eq!(text.encode(&text.body)?, raw);
            assert_eq!(text.encode_utf8(&text.body), "中文\n".as_bytes());
            assert_eq!(Encoding::from_str(encoding.as_str())?, encoding);
        }
        Ok(())
    }

    #[test]
    fn mixed_endings_and_invalid_text() -> Result<()> {
        let text = Text::read(b"one\ntwo\r\nthree\rfour")?;
        assert_eq!(
            text.encode("one\nnew\nthree\nfour")?,
            b"one\nnew\r\nthree\rfour"
        );
        assert!(Text::read(b"a\0b").is_err());
        assert!(Text::read(b"\xff\xfe\x01").is_err());
        assert!(Text::read(b"\xff").is_err());
        // WHATWG maps these bytes to U+3000, so the legacy PUA mapping would lose a character.
        let chinese = Text::read(b"\xd6\xd0")?;
        assert!(chinese.encode("\u{e5e5}").is_err());
        Ok(())
    }

    #[test]
    fn pure_lf_round_trips_without_rewriting_separators() -> Result<()> {
        let raw = b"one\ntwo\nthree\n";
        let text = Text::read(raw)?;
        assert_eq!(text.body, "one\ntwo\nthree\n");
        assert!(!text.body.contains('\r'));
        assert_eq!(text.encode(&text.body)?, raw);
        assert_eq!(text.encode_utf8(&text.body), raw);
        assert_eq!(
            text.encode("one\nchanged\nthree\n")?,
            b"one\nchanged\nthree\n"
        );
        // A single line has no ending to detect; it must still round-trip untouched.
        let single = Text::read(b"one")?;
        assert_eq!(single.body, "one");
        assert_eq!(single.encode("one")?, b"one");
        Ok(())
    }

    #[test]
    fn crlf_and_mixed_endings_round_trip() -> Result<()> {
        let crlf = Text::read(b"one\r\ntwo\r\n")?;
        assert_eq!(crlf.body, "one\ntwo\n");
        assert_eq!(crlf.encode(&crlf.body)?, b"one\r\ntwo\r\n");
        assert_eq!(crlf.encode("one\nnew\n")?, b"one\r\nnew\r\n");

        let mixed = Text::read(b"one\ntwo\r\nthree\rfour")?;
        assert_eq!(mixed.body, "one\ntwo\nthree\nfour");
        assert_eq!(mixed.encode(&mixed.body)?, b"one\ntwo\r\nthree\rfour");
        assert_eq!(
            mixed.encode_utf8("one\ntwo\nthree\nfour"),
            b"one\ntwo\r\nthree\rfour"
        );
        Ok(())
    }

    #[test]
    fn read_utf8_preserves_leading_zwnbsp_without_switching_to_bom() -> Result<()> {
        let raw = "\u{feff}hello\r\nworld".as_bytes();
        let text = Text::read_utf8(raw)?;
        assert_eq!(text.encoding, Encoding::Utf8);
        assert_eq!(text.body, "\u{feff}hello\nworld");
        assert_eq!(text.encode(&text.body)?, raw);
        Ok(())
    }

    #[test]
    fn search_decode_borrows_utf8_and_normalizes_line_endings() -> Result<()> {
        let plain = b"plain\ntext";
        let decoded = Text::decode_for_search(plain)?;
        assert!(matches!(decoded, Cow::Borrowed(_)));
        assert_eq!(decoded, "plain\ntext");
        assert_eq!(Text::decode_for_search(b"a\r\nb\rc\n")?, "a\nb\nc\n");
        assert_eq!(Text::decode_for_search(b"\xff\xfeN\0")?, "N");
        Ok(())
    }

    #[test]
    fn unknown_persisted_encoding_is_an_error() {
        assert!(Encoding::from_str("legacy-unknown").is_err());
    }
}
