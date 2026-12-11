//! System font enumeration for the three font zones (interface / writing / code).
//!
//! Everything here is safe Rust. An OpenType, TrueType or TrueType Collection file is
//! read by seeking to its table directory and pulling only the `name` and `post` tables,
//! so a 30 MB CJK font never lands in memory. Unreadable, truncated or permission-denied
//! files are skipped silently — a broken font must never break the font picker.
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::io::Cursor;
use std::{
    collections::{BTreeMap, HashSet},
    env,
    fs::{self, File},
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
};
use winreg::{
    enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_EXPAND_SZ, REG_SZ},
    RegKey,
};

/// Largest `name` table we are willing to buffer. Real tables are a few KiB; a CJK font
/// with a dozen localised names stays far below this.
const MAX_NAME_TABLE: u64 = 512 * 1024;
/// Sanity bound on the table directory of a single face.
const MAX_TABLES: u16 = 512;
/// Sanity bound on the `name` records of a single face.
const MAX_NAME_RECORDS: u16 = 4096;
/// Faces read from one collection (`ttcf`). Collections are small in practice.
const MAX_FACES: usize = 64;
const FONT_REGISTRY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts";
const FONT_EXTENSIONS: [&str; 4] = ["ttf", "otf", "ttc", "otc"];

/// Family names that are monospaced even when their `post` table lies or is absent.
const KNOWN_MONOSPACE: [&str; 14] = [
    "cascadia",
    "consolas",
    "jetbrains mono",
    "fira code",
    "sarasa mono",
    "maple mono",
    "courier",
    "source code pro",
    "noto sans mono",
    "dejavu sans mono",
    "iosevka",
    "hack",
    "lucida console",
    "inconsolata",
];

/// One installed font family, ready for a CSS `font-family` declaration.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct SystemFont {
    /// Canonical family name, used verbatim as a CSS `font-family` value.
    pub family: String,
    /// Localised (Chinese) family name when the font ships one, otherwise `family`.
    pub label: String,
    pub monospace: bool,
    pub path: String,
}

/// What a single face of a font file tells us.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Face {
    pub family: String,
    pub label: String,
    pub monospace: bool,
}

struct NameRecord {
    platform: u16,
    encoding: u16,
    language: u16,
    name_id: u16,
    length: u16,
    offset: u16,
}

struct TableRecord {
    tag: [u8; 4],
    offset: u32,
    length: u32,
}

fn u16_at(bytes: &[u8], index: usize) -> Option<u16> {
    let slice = bytes.get(index..index.checked_add(2)?)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], index: usize) -> Option<u32> {
    let slice = bytes.get(index..index.checked_add(4)?)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_at<R: Read + Seek>(reader: &mut R, offset: u64, buffer: &mut [u8]) -> Option<()> {
    reader.seek(SeekFrom::Start(offset)).ok()?;
    reader.read_exact(buffer).ok()
}

/// `true` for the four-byte sfnt version tags we understand.
fn is_sfnt_tag(tag: &[u8]) -> bool {
    matches!(tag, [0, 1, 0, 0] | b"true" | b"OTTO" | b"ttcf")
}

fn read_directory<R: Read + Seek>(
    reader: &mut R,
    base: u64,
    file_len: u64,
) -> Option<Vec<TableRecord>> {
    let mut header = [0u8; 12];
    read_at(reader, base, &mut header)?;
    if !is_sfnt_tag(&header[..4]) {
        return None;
    }
    let count = u16_at(&header, 4)?;
    if !(1..=MAX_TABLES).contains(&count) {
        return None;
    }
    let mut buffer = vec![0u8; usize::from(count) * 16];
    read_at(reader, base.checked_add(12)?, &mut buffer)?;
    let mut records = Vec::with_capacity(usize::from(count));
    for entry in buffer.as_chunks::<16>().0 {
        let tag: [u8; 4] = [entry[0], entry[1], entry[2], entry[3]];
        let offset = u32_at(entry, 8)?;
        let length = u32_at(entry, 12)?;
        // A table that points past the end of the file means the file is truncated.
        if u64::from(offset).checked_add(u64::from(length))? > file_len {
            return None;
        }
        records.push(TableRecord {
            tag,
            offset,
            length,
        });
    }
    Some(records)
}

fn find_table<'a>(records: &'a [TableRecord], tag: &[u8; 4]) -> Option<&'a TableRecord> {
    records.iter().find(|record| &record.tag == tag)
}

fn parse_name_records(table: &[u8]) -> Option<Vec<NameRecord>> {
    let count = u16_at(table, 2)?;
    if !(1..=MAX_NAME_RECORDS).contains(&count) {
        return None;
    }
    let records_end = 6usize.checked_add(usize::from(count) * 12)?;
    if records_end > table.len() {
        return None;
    }
    let mut records = Vec::with_capacity(usize::from(count));
    for entry in table[6..records_end].as_chunks::<12>().0 {
        records.push(NameRecord {
            platform: u16_at(entry, 0)?,
            encoding: u16_at(entry, 2)?,
            language: u16_at(entry, 4)?,
            name_id: u16_at(entry, 6)?,
            length: u16_at(entry, 8)?,
            offset: u16_at(entry, 10)?,
        });
    }
    Some(records)
}

fn decode_utf16be(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_be_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units)
}

/// The upper half of the Mac OS Roman encoding, which is all a family name can need.
const MAC_ROMAN_HIGH: &[char] = &[
    '\u{c4}', '\u{c5}', '\u{c7}', '\u{c9}', '\u{d1}', '\u{d6}', '\u{dc}', '\u{e1}', '\u{e0}',
    '\u{e2}', '\u{e4}', '\u{e3}', '\u{e5}', '\u{e7}', '\u{e9}', '\u{e8}', '\u{ea}', '\u{eb}',
    '\u{ed}', '\u{ec}', '\u{ee}', '\u{ef}', '\u{f1}', '\u{f3}', '\u{f2}', '\u{f4}', '\u{f6}',
    '\u{f5}', '\u{fa}', '\u{f9}', '\u{fb}', '\u{fc}', '\u{2020}', '\u{b0}', '\u{a2}', '\u{a3}',
    '\u{a7}', '\u{2022}', '\u{b6}', '\u{df}', '\u{ae}', '\u{a9}', '\u{2122}', '\u{b4}', '\u{a8}',
    '\u{2260}', '\u{c6}', '\u{d8}', '\u{221e}', '\u{b1}', '\u{2264}', '\u{2265}', '\u{a5}',
    '\u{b5}', '\u{2202}', '\u{2211}', '\u{220f}', '\u{3c0}', '\u{222b}', '\u{aa}', '\u{ba}',
    '\u{3a9}', '\u{e6}', '\u{f8}', '\u{bf}', '\u{a1}', '\u{ac}', '\u{221a}', '\u{192}', '\u{2248}',
    '\u{2206}', '\u{ab}', '\u{bb}', '\u{2026}', '\u{a0}', '\u{c0}', '\u{c3}', '\u{d5}', '\u{152}',
    '\u{153}', '\u{2013}', '\u{2014}', '\u{201c}', '\u{201d}', '\u{2018}', '\u{2019}', '\u{f7}',
    '\u{25ca}', '\u{ff}', '\u{178}', '\u{2044}', '\u{20ac}', '\u{2039}', '\u{203a}', '\u{fb01}',
    '\u{fb02}', '\u{2021}', '\u{b7}', '\u{201a}', '\u{201e}', '\u{2030}', '\u{c2}', '\u{ca}',
    '\u{c1}', '\u{cb}', '\u{c8}', '\u{cd}', '\u{ce}', '\u{cf}', '\u{cc}', '\u{d3}', '\u{d4}',
    '\u{f8ff}', '\u{d2}', '\u{da}', '\u{db}', '\u{d9}', '\u{131}', '\u{2c6}', '\u{2dc}', '\u{af}',
    '\u{2d8}', '\u{2d9}', '\u{2da}', '\u{b8}', '\u{2dd}', '\u{2db}', '\u{2c7}',
];

fn decode_mac_roman(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| match byte {
            0x00..=0x7f => char::from(*byte),
            other => MAC_ROMAN_HIGH
                .get(usize::from(other - 0x80))
                .copied()
                .unwrap_or('\u{fffd}'),
        })
        .collect()
}

fn decode_name(record: &NameRecord, table: &[u8], string_offset: usize) -> Option<String> {
    let start = string_offset.checked_add(usize::from(record.offset))?;
    let end = start.checked_add(usize::from(record.length))?;
    let bytes = table.get(start..end)?;
    let text = match record.platform {
        // Unicode and Windows platforms both store UTF-16BE strings.
        0 => decode_utf16be(bytes),
        3 if matches!(record.encoding, 0 | 1 | 10) => decode_utf16be(bytes),
        // Only Mac OS Roman is decoded; CJK Mac encodings are out of scope.
        1 if record.encoding == 0 => decode_mac_roman(bytes),
        _ => return None,
    };
    let trimmed = text.trim_matches(|c: char| c.is_control()).trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn is_chinese(language: u16) -> bool {
    matches!(language, 0x0804 | 0x0404 | 0x0C04)
}

/// Whether a family name is one of the monospaced families we recognise by name. The
/// lower-cased copy is built once instead of once per candidate.
fn is_known_monospace(english: &str) -> bool {
    let lower = english.to_lowercase();
    KNOWN_MONOSPACE.iter().any(|known| lower.contains(known))
}

struct Names {
    english: Option<String>,
    chinese: Option<String>,
}

fn collect_names(records: &[NameRecord], table: &[u8], name_id: u16) -> Names {
    let string_offset = usize::from(u16_at(table, 4).unwrap_or(0));
    let mut names = Names {
        english: None,
        chinese: None,
    };
    let mut zh_cn: Option<String> = None;
    let mut zh_other: Option<String> = None;
    let mut fallback: Option<String> = None;
    for record in records.iter().filter(|record| record.name_id == name_id) {
        let Some(text) = decode_name(record, table, string_offset) else {
            continue;
        };
        if record.platform == 3 && is_chinese(record.language) {
            if record.language == 0x0804 {
                zh_cn.get_or_insert(text);
            } else {
                zh_other.get_or_insert(text);
            }
            continue;
        }
        if record.platform == 3 && record.language == 0x0409 {
            names.english.get_or_insert(text);
            continue;
        }
        if record.platform == 1 && names.english.is_none() {
            names.english = Some(text);
            continue;
        }
        if fallback.is_none() {
            fallback = Some(text);
        }
    }
    names.chinese = zh_cn.or(zh_other);
    if names.english.is_none() {
        names.english = fallback;
    }
    names
}

fn read_face<R: Read + Seek>(reader: &mut R, base: u64, file_len: u64) -> Option<Face> {
    let records = read_directory(reader, base, file_len)?;
    let name_table = find_table(&records, b"name")?;
    if u64::from(name_table.length) > MAX_NAME_TABLE || name_table.length < 6 {
        return None;
    }
    let mut table = vec![0u8; name_table.length as usize];
    read_at(reader, u64::from(name_table.offset), &mut table)?;
    let name_records = parse_name_records(&table)?;
    // Typographic family (16) wins over the legacy family (1) so that
    // "Source Han Sans SC" is not reported as its "Source Han Sans" sub-family.
    let typographic = collect_names(&name_records, &table, 16);
    let legacy = collect_names(&name_records, &table, 1);
    let english = typographic.english.or(legacy.english)?;
    let chinese = typographic.chinese.or(legacy.chinese);
    let label = match chinese {
        Some(name) if !name.eq_ignore_ascii_case(&english) => name,
        _ => english.clone(),
    };
    let monospace = find_table(&records, b"post")
        .filter(|post| post.length >= 16)
        .and_then(|post| {
            let mut header = [0u8; 16];
            read_at(reader, u64::from(post.offset), &mut header)?;
            Some(u32_at(&header, 12)? != 0)
        })
        .unwrap_or(false)
        || is_known_monospace(&english);
    Some(Face {
        family: english,
        label,
        monospace,
    })
}

/// Parse every face of a font file. An empty result means "not a font we can read".
pub fn parse_font<R: Read + Seek>(reader: &mut R) -> Vec<Face> {
    let Ok(file_len) = reader.seek(SeekFrom::End(0)) else {
        return Vec::new();
    };
    if file_len < 12 {
        return Vec::new();
    }
    let mut tag = [0u8; 4];
    if read_at(reader, 0, &mut tag).is_none() {
        return Vec::new();
    }
    if &tag == b"ttcf" {
        let mut header = [0u8; 12];
        if read_at(reader, 0, &mut header).is_none() {
            return Vec::new();
        }
        let Some(count) = u32_at(&header, 8) else {
            return Vec::new();
        };
        let count = (count as usize).min(MAX_FACES);
        let mut offsets = vec![0u8; count * 4];
        if read_at(reader, 12, &mut offsets).is_none() {
            return Vec::new();
        }
        let mut faces = Vec::new();
        for entry in offsets.as_chunks::<4>().0 {
            let Some(offset) = u32_at(entry, 0) else {
                continue;
            };
            if let Some(face) = read_face(reader, u64::from(offset), file_len) {
                faces.push(face);
            }
        }
        return faces;
    }
    read_face(reader, 0, file_len).into_iter().collect()
}

/// Parse an in-memory font. Used by the tests and by nothing on the hot path.
#[cfg(test)]
pub fn parse_font_bytes(bytes: &[u8]) -> Vec<Face> {
    parse_font(&mut Cursor::new(bytes))
}

fn is_font_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            FONT_EXTENSIONS
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
        })
}

/// Every `REG_SZ` / `REG_EXPAND_SZ` value of the font key, exactly as it is stored.
fn registry_paths(hive: RegKey) -> Vec<String> {
    let Ok(key) = hive.open_subkey(FONT_REGISTRY) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for entry in key.enum_values().flatten() {
        let (_, value) = entry;
        if !matches!(value.vtype, REG_SZ | REG_EXPAND_SZ) {
            continue;
        }
        let units: Vec<u16> = value
            .bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        let text = String::from_utf16_lossy(&units);
        let text = text.trim_end_matches('\u{0}').trim();
        if text.is_empty() {
            continue;
        }
        paths.push(text.to_owned());
    }
    paths
}

/// The environment variables a `REG_EXPAND_SZ` font path is allowed to reference.
const FONT_ENV_VARS: [&str; 8] = [
    "SystemRoot",
    "WINDIR",
    "LOCALAPPDATA",
    "USERPROFILE",
    "ProgramFiles",
    "ProgramData",
    "APPDATA",
    "SystemDrive",
];

fn lookup_font_env(name: &str) -> Option<String> {
    FONT_ENV_VARS
        .iter()
        .find(|known| name.eq_ignore_ascii_case(known))
        .and_then(|known| env::var(known).ok())
}

/// Expand the `%NAME%` placeholders of a `REG_EXPAND_SZ` value. An unknown or unset
/// placeholder is left untouched, so a broken entry stays recognisable rather than
/// silently collapsing into a relative path.
fn expand_with(text: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        match lookup(name) {
            Some(value) => out.push_str(&value),
            None => {
                out.push('%');
                out.push_str(name);
                out.push('%');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

fn expand_env(text: &str) -> String {
    expand_with(text, lookup_font_env)
}

/// Turn a registry value into the file(s) it may point at. A relative name lives in the
/// user font directory for `HKCU` and in the system font directory for `HKLM`; a per-user
/// font that is not materialised there yet may still be a system-wide one.
fn resolve_registry_path(
    raw: &str,
    per_user: bool,
    system: Option<&Path>,
    user: Option<&Path>,
) -> Vec<PathBuf> {
    let expanded = PathBuf::from(expand_env(raw));
    if expanded.is_absolute() {
        return vec![expanded];
    }
    let mut bases: Vec<&Path> = Vec::new();
    if per_user {
        bases.extend(user);
    }
    bases.extend(system);
    bases.into_iter().map(|base| base.join(&expanded)).collect()
}

/// Drop every path whose lower-cased spelling was already seen. Windows paths are
/// case-insensitive, so `C:\Windows\Fonts\a.ttf` and `c:\windows\fonts\A.TTF` are one file.
#[cfg(test)]
fn dedupe(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen: HashSet<String> = HashSet::with_capacity(paths.len());
    let mut kept: Vec<PathBuf> = Vec::with_capacity(paths.len());
    for path in paths {
        if seen.insert(path.to_string_lossy().to_lowercase()) {
            kept.push(path);
        }
    }
    kept
}

/// The two directories Windows installs fonts into.
pub fn font_directories() -> Vec<PathBuf> {
    let mut directories = Vec::new();
    if let Some(root) = env::var_os("SystemRoot") {
        directories.push(PathBuf::from(root).join("Fonts"));
    }
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        directories.push(
            PathBuf::from(local)
                .join("Microsoft")
                .join("Windows")
                .join("Fonts"),
        );
    }
    directories
}

fn candidate_files() -> Vec<PathBuf> {
    let directories = font_directories();
    let mut files: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for directory in &directories {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let key = path.to_string_lossy().to_lowercase();
            if !seen.contains(&key) && path.is_file() && is_font_file(&path) {
                seen.insert(key);
                files.push(path);
            }
        }
    }
    // The registry adds fonts installed from a custom folder, plus per-user fonts that
    // are not yet materialised in the user font directory. Every standard font is listed
    // there as well, so the result has to be de-duplicated or each file is parsed twice.
    let system = env::var_os("SystemRoot").map(|root| PathBuf::from(root).join("Fonts"));
    let user = env::var_os("LOCALAPPDATA").map(|local| {
        PathBuf::from(local)
            .join("Microsoft")
            .join("Windows")
            .join("Fonts")
    });
    for (hive, per_user) in [
        (RegKey::predef(HKEY_LOCAL_MACHINE), false),
        (RegKey::predef(HKEY_CURRENT_USER), true),
    ] {
        for raw in registry_paths(hive) {
            for resolved in
                resolve_registry_path(&raw, per_user, system.as_deref(), user.as_deref())
            {
                let key = resolved.to_string_lossy().to_lowercase();
                if !seen.contains(&key) && resolved.is_file() && is_font_file(&resolved) {
                    seen.insert(key);
                    files.push(resolved);
                }
            }
        }
    }
    files
}

/// Walk the machine and return every readable font family, deduplicated and sorted.
pub fn scan() -> Vec<SystemFont> {
    let mut fonts: BTreeMap<String, SystemFont> = BTreeMap::new();
    for path in candidate_files() {
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let mut file = BufReader::new(file);
        for face in parse_font(&mut file) {
            // Windows ships vertical-layout aliases such as "@SimSun"; they are not
            // usable as a horizontal `font-family` and would only confuse the picker.
            if face.family.starts_with('@') || face.family.is_empty() {
                continue;
            }
            fonts
                .entry(face.family.to_lowercase())
                .or_insert_with(|| SystemFont {
                    family: face.family,
                    label: face.label,
                    monospace: face.monospace,
                    path: path.to_string_lossy().into_owned(),
                });
        }
    }
    // The map is keyed by the lower-cased family, so its values already come out in
    // case-insensitive order; a second `sort_by` would only repeat that work.
    fonts.into_values().collect()
}

#[derive(Default)]
struct FontCache {
    fonts: Mutex<Option<Vec<SystemFont>>>,
    generation: AtomicU64,
}

static CACHE: OnceLock<FontCache> = OnceLock::new();

/// Cached enumeration. `refresh` forces a rescan, which is what the picker's reload
/// button uses after the user installs a font.
pub fn system_fonts(refresh: bool) -> Vec<SystemFont> {
    let cache = CACHE.get_or_init(FontCache::default);
    let generation = cache.generation.load(Ordering::Acquire);
    let mut guard = cache.fonts.lock().expect("font cache poisoned");
    if let Some(fonts) = guard.as_ref() {
        if !refresh || generation != cache.generation.load(Ordering::Relaxed) {
            return fonts.clone();
        }
    }
    let fonts = scan();
    *guard = Some(fonts.clone());
    cache.generation.fetch_add(1, Ordering::Release);
    fonts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One `name` record plus its UTF-16BE payload.
    struct Entry {
        platform: u16,
        encoding: u16,
        language: u16,
        name_id: u16,
        text: String,
    }

    fn utf16be(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .flat_map(|unit| unit.to_be_bytes())
            .collect()
    }

    /// Build a minimal but valid sfnt with a `name` table and an optional `post` table.
    /// `base` is where the face starts inside its file; a TTC needs absolute table offsets.
    fn sfnt_at(entries: &[Entry], fixed_pitch: Option<u32>, base: usize) -> Vec<u8> {
        let mut records: Vec<u8> = Vec::new();
        let mut strings: Vec<u8> = Vec::new();
        for entry in entries {
            let payload = if entry.platform == 1 {
                entry.text.as_bytes().to_vec()
            } else {
                utf16be(&entry.text)
            };
            records.extend_from_slice(&entry.platform.to_be_bytes());
            records.extend_from_slice(&entry.encoding.to_be_bytes());
            records.extend_from_slice(&entry.language.to_be_bytes());
            records.extend_from_slice(&entry.name_id.to_be_bytes());
            records.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            records.extend_from_slice(&(strings.len() as u16).to_be_bytes());
            strings.extend_from_slice(&payload);
        }
        let mut name_table: Vec<u8> = Vec::new();
        name_table.extend_from_slice(&0u16.to_be_bytes()); // format
        name_table.extend_from_slice(&(entries.len() as u16).to_be_bytes());
        name_table.extend_from_slice(&((6 + records.len()) as u16).to_be_bytes());
        name_table.extend_from_slice(&records);
        name_table.extend_from_slice(&strings);

        let mut post_table: Vec<u8> = Vec::new();
        if let Some(pitch) = fixed_pitch {
            post_table.extend_from_slice(&0x0003_0000u32.to_be_bytes()); // version 3.0
            post_table.extend_from_slice(&0u32.to_be_bytes()); // italicAngle
            post_table.extend_from_slice(&0i16.to_be_bytes()); // underlinePosition
            post_table.extend_from_slice(&0i16.to_be_bytes()); // underlineThickness
            post_table.extend_from_slice(&pitch.to_be_bytes());
            post_table.extend_from_slice(&[0u8; 4]);
        }

        let tables: Vec<(&[u8; 4], Vec<u8>)> = [(b"name", name_table), (b"post", post_table)]
            .into_iter()
            .filter(|(_, data)| !data.is_empty())
            .collect();

        let count = tables.len() as u16;
        let mut font: Vec<u8> = Vec::new();
        font.extend_from_slice(&[0, 1, 0, 0]); // sfnt version
        font.extend_from_slice(&count.to_be_bytes());
        font.extend_from_slice(&[0u8; 6]); // searchRange / entrySelector / rangeShift
        let mut offset = base + 12 + usize::from(count) * 16;
        for (tag, data) in &tables {
            font.extend_from_slice(*tag);
            font.extend_from_slice(&0u32.to_be_bytes()); // checksum
            font.extend_from_slice(&(offset as u32).to_be_bytes());
            font.extend_from_slice(&(data.len() as u32).to_be_bytes());
            offset += data.len();
        }
        for (_, data) in &tables {
            font.extend_from_slice(data);
        }
        font
    }

    fn sfnt(entries: &[Entry], fixed_pitch: Option<u32>) -> Vec<u8> {
        sfnt_at(entries, fixed_pitch, 0)
    }

    /// Wrap several faces in a `ttcf` collection with absolute table offsets.
    fn collection(faces: &[(&[Entry], Option<u32>)]) -> Vec<u8> {
        let mut offsets: Vec<usize> = Vec::new();
        let mut offset = 12 + faces.len() * 4;
        for (entries, pitch) in faces {
            offsets.push(offset);
            offset += sfnt_at(entries, *pitch, 0).len();
        }
        let mut collection: Vec<u8> = Vec::new();
        collection.extend_from_slice(b"ttcf");
        collection.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        collection.extend_from_slice(&(faces.len() as u32).to_be_bytes());
        for start in &offsets {
            collection.extend_from_slice(&(*start as u32).to_be_bytes());
        }
        for ((entries, pitch), start) in faces.iter().zip(&offsets) {
            collection.extend_from_slice(&sfnt_at(entries, *pitch, *start));
        }
        collection
    }

    fn windows(name_id: u16, language: u16, text: &str) -> Entry {
        Entry {
            platform: 3,
            encoding: 1,
            language,
            name_id,
            text: text.to_owned(),
        }
    }

    #[test]
    fn typographic_family_wins_over_legacy_family() {
        let font = sfnt(
            &[
                windows(1, 0x0409, "Source Han Sans"),
                windows(16, 0x0409, "Source Han Sans SC"),
            ],
            None,
        );
        let faces = parse_font_bytes(&font);
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].family, "Source Han Sans SC");
        assert_eq!(faces[0].label, "Source Han Sans SC");
    }

    #[test]
    fn legacy_family_is_the_fallback() {
        let font = sfnt(&[windows(1, 0x0409, "Consolas")], None);
        let faces = parse_font_bytes(&font);
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].family, "Consolas");
    }

    #[test]
    fn chinese_label_is_kept_next_to_the_english_family() {
        let font = sfnt(
            &[
                windows(1, 0x0409, "Microsoft YaHei"),
                windows(1, 0x0804, "微软雅黑"),
            ],
            None,
        );
        let faces = parse_font_bytes(&font);
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].family, "Microsoft YaHei");
        assert_eq!(faces[0].label, "微软雅黑");
    }

    #[test]
    fn identical_chinese_name_does_not_duplicate_the_label() {
        let font = sfnt(
            &[windows(1, 0x0409, "SimSun"), windows(1, 0x0804, "SimSun")],
            None,
        );
        assert_eq!(parse_font_bytes(&font)[0].label, "SimSun");
    }

    #[test]
    fn macintosh_roman_name_is_decoded() {
        let font = sfnt(
            &[Entry {
                platform: 1,
                encoding: 0,
                language: 0,
                name_id: 1,
                text: "Helvetica".to_owned(),
            }],
            None,
        );
        assert_eq!(parse_font_bytes(&font)[0].family, "Helvetica");
    }

    #[test]
    fn post_table_marks_a_fixed_pitch_face() {
        let fixed = sfnt(&[windows(1, 0x0409, "My Mono")], Some(1));
        assert!(parse_font_bytes(&fixed)[0].monospace);
        let proportional = sfnt(&[windows(1, 0x0409, "My Sans")], Some(0));
        assert!(!parse_font_bytes(&proportional)[0].monospace);
    }

    #[test]
    fn known_monospace_names_survive_a_missing_post_table() {
        for family in [
            "Cascadia Code",
            "JetBrains Mono",
            "Sarasa Mono SC",
            "Courier New",
        ] {
            let font = sfnt(&[windows(1, 0x0409, family)], None);
            assert!(parse_font_bytes(&font)[0].monospace, "{family}");
        }
    }

    #[test]
    fn collections_expose_every_face() {
        let first = [windows(1, 0x0409, "Microsoft YaHei")];
        let second = [windows(1, 0x0409, "Microsoft YaHei UI")];
        let faces = parse_font_bytes(&collection(&[(&first, None), (&second, None)]));
        assert_eq!(faces.len(), 2);
        assert_eq!(faces[0].family, "Microsoft YaHei");
        assert_eq!(faces[1].family, "Microsoft YaHei UI");
    }

    #[test]
    fn truncated_and_garbage_files_are_skipped() {
        assert!(parse_font_bytes(&[]).is_empty());
        assert!(parse_font_bytes(&[0u8; 4]).is_empty());
        assert!(parse_font_bytes(b"not a font file at all").is_empty());

        let font = sfnt(&[windows(1, 0x0409, "Broken")], Some(1));
        // Every prefix must fail cleanly rather than panic on an out-of-range seek.
        for length in 0..font.len() {
            assert!(
                parse_font_bytes(&font[..length]).is_empty(),
                "prefix of {length} bytes should not parse"
            );
        }
    }

    #[test]
    fn a_table_pointing_past_the_end_is_rejected() {
        let mut font = sfnt(&[windows(1, 0x0409, "Lying")], None);
        // The first table record starts at byte 12; its length lives at +12.
        let length = 12 + 12;
        font[length..length + 4].copy_from_slice(&0x00ff_ffffu32.to_be_bytes());
        assert!(parse_font_bytes(&font).is_empty());
    }

    #[test]
    fn vertical_layout_aliases_are_dropped_by_the_scanner() {
        // `@SimSun` is a Windows vertical alias, never a usable horizontal family.
        let font = sfnt(&[windows(1, 0x0409, "@SimSun")], None);
        assert_eq!(parse_font_bytes(&font)[0].family, "@SimSun");
        assert!(scan().iter().all(|entry| !entry.family.starts_with('@')));
    }

    #[test]
    fn font_extension_matching_is_case_insensitive() {
        assert!(is_font_file(Path::new(r"C:\Windows\Fonts\msyh.TTC")));
        assert!(is_font_file(Path::new("a.otf")));
        assert!(!is_font_file(Path::new("a.ttf.bak")));
        assert!(!is_font_file(Path::new("a.woff2")));
    }

    /// The directory scan and the registry list the same standard fonts; without this the
    /// scanner would open and parse every one of them twice.
    #[test]
    fn duplicate_paths_are_dropped_case_insensitively() {
        let kept = dedupe(vec![
            PathBuf::from(r"C:\Windows\Fonts\msyh.ttc"),
            PathBuf::from(r"c:\windows\fonts\MSYH.TTC"),
            PathBuf::from(r"C:\Windows\Fonts\consola.ttf"),
            PathBuf::from(r"C:\Windows\Fonts\msyh.ttc"),
        ]);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0], PathBuf::from(r"C:\Windows\Fonts\msyh.ttc"));
        assert_eq!(kept[1], PathBuf::from(r"C:\Windows\Fonts\consola.ttf"));
    }

    #[test]
    fn env_placeholders_are_expanded_and_unknown_ones_survive() {
        let lookup = |name: &str| match name.to_ascii_lowercase().as_str() {
            "systemroot" => Some(r"C:\Windows".to_owned()),
            "localappdata" => Some(r"C:\Users\wzx\AppData\Local".to_owned()),
            _ => None,
        };
        assert_eq!(
            expand_with(r"%SystemRoot%\Fonts\msyh.ttc", lookup),
            r"C:\Windows\Fonts\msyh.ttc"
        );
        // The match is case-insensitive, exactly as Windows treats a variable name.
        assert_eq!(
            expand_with(r"%SYSTEMROOT%\Fonts\a.ttf", lookup),
            r"C:\Windows\Fonts\a.ttf"
        );
        assert_eq!(
            expand_with(r"%LOCALAPPDATA%\Microsoft\Windows\Fonts\b.ttf", lookup),
            r"C:\Users\wzx\AppData\Local\Microsoft\Windows\Fonts\b.ttf"
        );
        // An unknown variable, an unterminated placeholder and a bare path stay as they are.
        assert_eq!(
            expand_with(r"%NOPE%\Fonts\c.ttf", lookup),
            r"%NOPE%\Fonts\c.ttf"
        );
        assert_eq!(
            expand_with(r"C:\Fonts\%dangling", lookup),
            r"C:\Fonts\%dangling"
        );
        assert_eq!(expand_with(r"msyh.ttc", lookup), r"msyh.ttc");
        assert_eq!(expand_with("100% done", lookup), "100% done");
    }

    /// `HKCU` names a per-user font, so a relative value must be tried against the user font
    /// directory first; only `HKLM` defaults straight to the system directory.
    #[test]
    fn relative_registry_names_resolve_per_hive() {
        let system = Path::new(r"C:\Windows\Fonts");
        let user = Path::new(r"C:\Users\wzx\AppData\Local\Microsoft\Windows\Fonts");

        assert_eq!(
            resolve_registry_path("msyh.ttc", false, Some(system), Some(user)),
            vec![system.join("msyh.ttc")]
        );
        assert_eq!(
            resolve_registry_path("msyh.ttc", true, Some(system), Some(user)),
            vec![user.join("msyh.ttc"), system.join("msyh.ttc")]
        );
        // Without a user directory the per-user value still falls back to the system one.
        assert_eq!(
            resolve_registry_path("msyh.ttc", true, Some(system), None),
            vec![system.join("msyh.ttc")]
        );
        // An absolute value is taken as it is, whoever wrote it.
        assert_eq!(
            resolve_registry_path(r"D:\MyFonts\x.otf", true, Some(system), Some(user)),
            vec![PathBuf::from(r"D:\MyFonts\x.otf")]
        );
    }

    #[test]
    fn known_monospace_names_are_matched_case_insensitively() {
        assert!(is_known_monospace("Cascadia Code"));
        assert!(is_known_monospace("SARASA MONO SC"));
        assert!(is_known_monospace("JetBrains Mono"));
        assert!(!is_known_monospace("Microsoft YaHei"));
        assert!(!is_known_monospace(""));
    }

    #[test]
    fn simplified_chinese_wins_over_traditional_chinese_regardless_of_record_order() {
        let font = sfnt(
            &[
                windows(1, 0x0409, "Noto Sans CJK"),
                windows(1, 0x0404, "思源黑體"),
                windows(1, 0x0804, "思源黑体"),
            ],
            None,
        );
        let faces = parse_font_bytes(&font);
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].label, "思源黑体");

        // Traditional Chinese remains the fallback when 0x0804 is absent.
        let tc_only = sfnt(
            &[
                windows(1, 0x0409, "Taipei Sans"),
                windows(1, 0x0404, "台北黑體"),
            ],
            None,
        );
        assert_eq!(parse_font_bytes(&tc_only)[0].label, "台北黑體");
    }

    #[test]
    fn font_env_vars_include_common_windows_install_roots() {
        for name in ["ProgramFiles", "ProgramData", "APPDATA", "SystemDrive"] {
            assert!(
                FONT_ENV_VARS
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(name)),
                "missing {name} in FONT_ENV_VARS"
            );
        }
    }
}
