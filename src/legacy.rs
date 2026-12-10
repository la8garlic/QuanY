//! Find old QuanY editions and retire them through the Windows Recycle Bin.
//!
//! QuanY ships as a per-user NSIS install now, but readers still have portable copies, older
//! installs and orphaned `QuanY-Data` folders on disk. This module finds them **only when the
//! user asks**, reports what it found (version, running state, library size) and moves the
//! selected items to the Recycle Bin — never deleting a file outright.
//!
//! Everything here is deliberately conservative: the current executable, its folder and the
//! live data directory are never candidates; every path handed back by the renderer is
//! re-validated; and an `.exe` is only touched after its own PE resources confirm it is a
//! QuanY GUI build.

use crate::{association, language::tr, standby};
use rusqlite::OpenFlags;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    io::{self, Read, Seek, SeekFrom},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

/// A version resource larger than this is malformed; stop reading rather than trust it.
const MAX_VERSION_BLOCK: usize = 256 * 1024;
/// Never read a candidate executable bigger than this just to inspect its resources.
const MAX_EXECUTABLE_BYTES: u64 = 128 * 1024 * 1024;
/// Hard ceiling for one directory walk, so a wrong drive letter cannot turn into a full scan.
const MAX_SCAN_ENTRIES: usize = 50_000;
const SCAN_BUDGET: Duration = Duration::from_secs(20);
/// Ceiling for one `QuanY-Data` size walk; a WebView cache can hold hundreds of thousands of files.
const MAX_DATA_ENTRIES: usize = 20_000;
const DATA_FOLDER: &str = "QuanY-Data";
const DATA_MARKERS: [&str; 4] = ["quany.sqlite3", "writer.lock", "drafts", "webview"];
const SKIPPED_DIRECTORIES: [&str; 18] = [
    "windows",
    "system volume information",
    "$recycle.bin",
    "recovery",
    "perflogs",
    "msocache",
    "config.msi",
    "node_modules",
    ".git",
    ".hg",
    ".svn",
    "target",
    ".quany-dev",
    "ebwebview",
    "webview",
    "cache",
    "code cache",
    "gpucache",
];

/// How a candidate was found.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LegacyKind {
    Portable,
    OtherInstall,
    OrphanData,
    BrokenReference,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct LegacyDataInfo {
    pub path: String,
    pub size_bytes: u64,
    pub has_database: bool,
    pub document_count: Option<u64>,
    pub unsaved_draft_count: Option<u64>,
    pub drafts_file_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct LegacyCandidate {
    pub id: String,
    pub kind: LegacyKind,
    pub exe_path: Option<String>,
    pub version: Option<String>,
    pub exe_size_bytes: Option<u64>,
    pub modified_secs: Option<u64>,
    pub data_dir: Option<LegacyDataInfo>,
    pub running_pids: Vec<u32>,
    pub sources: Vec<String>,
    pub registry_refs: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LegacyScanRequest {
    pub include_common_dirs: bool,
    pub extra_dirs: Vec<String>,
    pub max_depth: Option<usize>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LegacyScanReport {
    pub current_exe: String,
    pub current_version: String,
    pub scanned_roots: Vec<String>,
    pub items: Vec<LegacyCandidate>,
    pub autostart: crate::standby::AutostartStatus,
    pub association_stale_refs: Vec<crate::association::AssociationResidual>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LegacyCleanupTarget {
    pub id: String,
    pub exe_path: Option<String>,
    pub data_dir_path: Option<String>,
    pub delete_data_dir: bool,
    pub stop_running: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LegacyCleanupItemResult {
    pub id: String,
    pub ok: bool,
    pub trashed_paths: Vec<String>,
    pub stopped_pids: Vec<u32>,
    pub cleaned_registry_refs: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LegacyCleanupReport {
    pub results: Vec<LegacyCleanupItemResult>,
    pub autostart: crate::standby::AutostartStatus,
    pub association_stale_refs: Vec<crate::association::AssociationResidual>,
}

// ---------------------------------------------------------------------------
// Portable-executable resources: identify a QuanY GUI build with plain, bounds-checked reads.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct VersionStrings {
    product_name: Option<String>,
    file_description: Option<String>,
    company_name: Option<String>,
    legal_copyright: Option<String>,
    product_version: Option<String>,
    file_version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ExecutableInfo {
    version: Option<String>,
}

#[derive(Clone, Copy)]
struct Section {
    virtual_address: u32,
    virtual_size: u32,
    raw_pointer: u32,
    raw_size: u32,
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn align4_checked(value: usize) -> Option<usize> {
    value.checked_add(3).map(|v| v & !3)
}

#[cfg(test)]
fn optional_header(bytes: &[u8]) -> Option<(usize, u16, usize)> {
    if !bytes.starts_with(b"MZ") {
        return None;
    }
    let pe_offset = u32_at(bytes, 0x3c)? as usize;
    if bytes.get(pe_offset..pe_offset.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let coff = pe_offset.checked_add(4)?;
    let optional_size = u16_at(bytes, coff.checked_add(16)?)? as usize;
    let optional = coff.checked_add(20)?;
    let magic = u16_at(bytes, optional)?;
    (magic == 0x10b || magic == 0x20b).then_some((optional, magic, optional_size))
}

/// `IMAGE_OPTIONAL_HEADER.Subsystem`: 2 is a Windows GUI program, 3 a console program. The CLI
/// (`bin\quany.exe`) is a console build, so this one field already excludes it.
#[cfg(test)]
fn pe_subsystem(bytes: &[u8]) -> Option<u16> {
    let (optional, _, _) = optional_header(bytes)?;
    u16_at(bytes, optional.checked_add(68)?)
}

#[cfg(test)]
fn sections(bytes: &[u8]) -> Option<Vec<Section>> {
    let (optional, _, optional_size) = optional_header(bytes)?;
    let coff = optional.checked_sub(20)?;
    let count = u16_at(bytes, coff.checked_add(2)?)? as usize;
    let start = optional.checked_add(optional_size)?;
    (0..count)
        .map(|index| {
            let base = start.checked_add(index.checked_mul(40)?)?;
            Some(Section {
                virtual_size: u32_at(bytes, base.checked_add(8)?)?,
                virtual_address: u32_at(bytes, base.checked_add(12)?)?,
                raw_size: u32_at(bytes, base.checked_add(16)?)?,
                raw_pointer: u32_at(bytes, base.checked_add(20)?)?,
            })
        })
        .collect()
}

fn rva_to_offset(sections: &[Section], rva: u32) -> Option<usize> {
    for section in sections {
        let span = section.virtual_size.max(section.raw_size);
        let end = section.virtual_address.checked_add(span)?;
        let delta = rva.wrapping_sub(section.virtual_address);
        if rva >= section.virtual_address && rva < end && delta < section.raw_size {
            return section
                .raw_pointer
                .checked_add(delta)
                .map(|value| value as usize);
        }
    }
    None
}

/// Walk one resource directory level and return the first entry's data offset.
fn first_resource_entry(bytes: &[u8], directory: usize, limit: usize) -> Option<u32> {
    let named = u16_at(bytes, directory.checked_add(12)?)? as usize;
    let ids = u16_at(bytes, directory.checked_add(14)?)? as usize;
    if named.checked_add(ids)? == 0 {
        return None;
    }
    let entry = directory.checked_add(16)?;
    if entry.checked_add(8)? > limit {
        return None;
    }
    u32_at(bytes, entry.checked_add(4)?)
}

/// Find the `RT_VERSION` (id 16) subdirectory inside the resource root.
fn version_directory(bytes: &[u8], root: usize, limit: usize) -> Option<u32> {
    let named = u16_at(bytes, root.checked_add(12)?)? as usize;
    let ids = u16_at(bytes, root.checked_add(14)?)? as usize;
    for index in 0..named.checked_add(ids)? {
        let entry = root.checked_add(16)?.checked_add(index.checked_mul(8)?)?;
        if entry.checked_add(8)? > limit {
            return None;
        }
        let name = u32_at(bytes, entry)?;
        if name == 16 {
            return u32_at(bytes, entry.checked_add(4)?);
        }
    }
    None
}

/// The bytes of the `RT_VERSION` resource, or `None` when this file has no usable resource tree.
#[cfg(test)]
fn version_resource(bytes: &[u8]) -> Option<&[u8]> {
    let (optional, magic, _) = optional_header(bytes)?;
    let directory_offset = optional.checked_add(if magic == 0x20b { 128 } else { 112 })?;
    let resource_rva = u32_at(bytes, directory_offset)?;
    let resource_size = u32_at(bytes, directory_offset.checked_add(4)?)? as usize;
    if resource_rva == 0 || resource_size == 0 {
        return None;
    }
    let sections = sections(bytes)?;
    let base = rva_to_offset(&sections, resource_rva)?;
    let limit = base.checked_add(resource_size)?.min(bytes.len());
    let type_dir = version_directory(bytes, base, limit)? & 0x7fff_ffff;
    let name_dir =
        first_resource_entry(bytes, base.checked_add(type_dir as usize)?, limit)? & 0x7fff_ffff;
    let data_entry = first_resource_entry(bytes, base.checked_add(name_dir as usize)?, limit)?;
    if data_entry & 0x8000_0000 != 0 {
        return None;
    }
    let entry = base.checked_add(data_entry as usize)?;
    let data_rva = u32_at(bytes, entry)?;
    let data_size = u32_at(bytes, entry.checked_add(4)?)? as usize;
    if data_size == 0 || data_size > MAX_VERSION_BLOCK {
        return None;
    }
    let offset = rva_to_offset(&sections, data_rva)?;
    bytes.get(offset..offset.checked_add(data_size)?)
}

struct VersionBlock {
    key: String,
    value: (usize, usize),
    children: usize,
    end: usize,
}

fn read_utf16z(bytes: &[u8], start: usize, end: usize) -> Option<(String, usize)> {
    let mut units = Vec::new();
    let mut offset = start;
    while offset.checked_add(2)? <= end {
        let slice = bytes.get(offset..offset + 2)?;
        let unit = u16::from_le_bytes([slice[0], slice[1]]);
        offset += 2;
        if unit == 0 {
            return Some((String::from_utf16_lossy(&units), offset));
        }
        if units.len() >= 4096 {
            return None;
        }
        units.push(unit);
    }
    None
}

fn version_block_at(bytes: &[u8], offset: usize, limit: usize) -> Option<VersionBlock> {
    let length = u16_at(bytes, offset)? as usize;
    let value_length = u16_at(bytes, offset.checked_add(2)?)? as usize;
    let value_type = u16_at(bytes, offset.checked_add(4)?)?;
    if length < 8 {
        return None;
    }
    let end = offset.checked_add(length)?;
    if end > limit || end > bytes.len() {
        return None;
    }
    let (key, after_key) = read_utf16z(bytes, offset.checked_add(6)?, end)?;
    let value_bytes = if value_type == 1 {
        value_length.checked_mul(2)?
    } else {
        value_length
    };
    let (value, children) = if value_bytes == 0 {
        let clamped = align4_checked(after_key)?.min(end);
        ((clamped, 0), clamped)
    } else {
        let value_offset = align4_checked(after_key)?;
        if value_offset > end {
            return None;
        }
        let available = end - value_offset;
        // Text string blocks (`wType == 1`) from some resource compilers include a trailing NUL
        // in `wValueLength` that sits right at `end`; cap to the block slice rather than dropping it.
        let actual_bytes = if value_type == 1 {
            value_bytes.min(available)
        } else {
            if value_bytes > available {
                return None;
            }
            value_bytes
        };
        let value_end = value_offset.checked_add(actual_bytes)?;
        (
            (value_offset, actual_bytes),
            align4_checked(value_end)?.min(end),
        )
    };
    Some(VersionBlock {
        key,
        value,
        children,
        end,
    })
}

fn child_blocks(bytes: &[u8], start: usize, end: usize) -> Vec<VersionBlock> {
    let mut blocks = Vec::new();
    let mut offset = start;
    while offset.checked_add(6).is_some_and(|next| next <= end) {
        let Some(block) = version_block_at(bytes, offset, end) else {
            break;
        };
        if block.end <= offset {
            break;
        }
        // In Windows PE `VS_VERSIONINFO`, `wLength` does not include inter-sibling DWORD padding,
        // so the next sibling starts on the next 4-byte boundary after `block.end`.
        let Some(next) = align4_checked(block.end) else {
            break;
        };
        offset = next;
        blocks.push(block);
    }
    blocks
}

fn block_string(bytes: &[u8], block: &VersionBlock) -> Option<String> {
    let (start, length) = block.value;
    let slice = bytes.get(start..start.checked_add(length)?)?;
    let units: Vec<u16> = slice
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|&unit| unit != 0)
        .collect();
    let text = String::from_utf16_lossy(&units);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn format_fixed_version(ms: u32, ls: u32) -> String {
    let parts = [ms >> 16, ms & 0xffff, ls >> 16, ls & 0xffff];
    let mut text = parts
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(".");
    // `3.2.0.0` reads better as `3.2.0`; the build field is almost always zero.
    while text.ends_with(".0") && text.matches('.').count() > 2 {
        text.truncate(text.len() - 2);
    }
    text
}

fn parse_version_strings(data: &[u8]) -> Option<VersionStrings> {
    let root = version_block_at(data, 0, data.len())?;
    let mut strings = VersionStrings::default();
    if root.value.1 >= 52 {
        let fixed = data.get(root.value.0..root.value.0.checked_add(52)?)?;
        if u32_at(fixed, 0) == Some(0xFEEF04BD) {
            strings.file_version =
                Some(format_fixed_version(u32_at(fixed, 8)?, u32_at(fixed, 12)?));
            strings.product_version =
                Some(format_fixed_version(u32_at(fixed, 16)?, u32_at(fixed, 20)?));
        }
    }
    for child in child_blocks(data, root.children, root.end) {
        if !child.key.eq_ignore_ascii_case("StringFileInfo") {
            continue;
        }
        for table in child_blocks(data, child.children, child.end) {
            for entry in child_blocks(data, table.children, table.end) {
                let Some(value) = block_string(data, &entry) else {
                    continue;
                };
                match entry.key.to_ascii_lowercase().as_str() {
                    "productname" => strings.product_name = Some(value),
                    "filedescription" => strings.file_description = Some(value),
                    "companyname" => strings.company_name = Some(value),
                    "legalcopyright" => strings.legal_copyright = Some(value),
                    "productversion" => strings.product_version = Some(value),
                    "fileversion" => strings.file_version = Some(value),
                    _ => (),
                }
            }
        }
    }
    Some(strings)
}

fn text_names_quany(value: &str) -> bool {
    value.contains("泉涌") || value.contains("笺记") || value.to_lowercase().contains("quany")
}

/// A real QuanY GUI build, told apart from the CLI, an NSIS stub and unrelated programs.
///
/// The live build carries `ProductName = 泉涌` and `CompanyName = la8garlic`; `OriginalFilename`
/// is empty, so it is never used. Older v1/v2 builds are matched through their description or
/// copyright instead.
fn is_quany_executable(path: &Path, strings: &VersionStrings) -> bool {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if ["setup", "uninstall", "unins0"]
        .iter()
        .any(|marker| file_name.contains(marker))
    {
        return false;
    }
    let description = strings.file_description.as_deref().unwrap_or("");
    let description_lower = description.to_lowercase();
    if description_lower.contains("nullsoft") || description_lower.contains("installer") {
        return false;
    }
    let product = strings
        .product_name
        .as_deref()
        .is_some_and(|name| name == "泉涌" || text_names_quany(name));
    let company = strings.company_name.as_deref().unwrap_or("");
    let copyright = strings.legal_copyright.as_deref().unwrap_or("");
    let company_matches = company.eq_ignore_ascii_case("la8garlic")
        || copyright.to_lowercase().contains("la8garlic")
        || copyright.to_lowercase().contains("quany")
        || text_names_quany(description);
    product && company_matches
}

fn read_executable(path: &Path) -> io::Result<Option<ExecutableInfo>> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() || metadata.len() < 0x40 || metadata.len() > MAX_EXECUTABLE_BYTES {
        return Ok(None);
    }
    let mut file = fs::File::open(path)?;
    let mut dos = [0u8; 0x40];
    file.read_exact(&mut dos)?;
    if !dos.starts_with(b"MZ") {
        return Ok(None);
    }
    let Some(pe_offset) = u32_at(&dos, 0x3c).map(u64::from) else {
        return Ok(None);
    };
    let Some(coff_offset) = pe_offset.checked_add(4) else {
        return Ok(None);
    };
    if pe_offset
        .checked_add(24)
        .is_none_or(|end| end > metadata.len())
    {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(pe_offset))?;
    let mut signature = [0u8; 4];
    file.read_exact(&mut signature)?;
    if &signature != b"PE\0\0" {
        return Ok(None);
    }
    let mut coff = [0u8; 20];
    file.read_exact(&mut coff)?;
    let Some(section_count) = u16_at(&coff, 2).map(usize::from) else {
        return Ok(None);
    };
    let Some(optional_size) = u16_at(&coff, 16).map(usize::from) else {
        return Ok(None);
    };
    let Some(optional_offset) = coff_offset.checked_add(20) else {
        return Ok(None);
    };
    let Some(section_offset) = optional_offset.checked_add(optional_size as u64) else {
        return Ok(None);
    };
    let Some(table_size) = section_count.checked_mul(40) else {
        return Ok(None);
    };
    let Some(header_end) = section_offset.checked_add(table_size as u64) else {
        return Ok(None);
    };
    if header_end > metadata.len() {
        return Ok(None);
    }
    let mut optional = vec![0u8; optional_size];
    file.seek(SeekFrom::Start(optional_offset))?;
    file.read_exact(&mut optional)?;
    let directory = match u16_at(&optional, 0) {
        Some(0x10b) => 112,
        Some(0x20b) => 128,
        _ => return Ok(None),
    };
    if u16_at(&optional, 68) != Some(2) {
        return Ok(None);
    }
    let Some(resource_rva) = u32_at(&optional, directory) else {
        return Ok(None);
    };
    let Some(resource_size) = u32_at(&optional, directory + 4) else {
        return Ok(None);
    };
    if resource_rva == 0 || resource_size == 0 {
        return Ok(None);
    }
    let mut table = vec![0u8; table_size];
    file.seek(SeekFrom::Start(section_offset))?;
    file.read_exact(&mut table)?;
    let sections = table
        .as_chunks::<40>()
        .0
        .iter()
        .map(|section| Section {
            virtual_size: u32_at(section, 8).unwrap_or(0),
            virtual_address: u32_at(section, 12).unwrap_or(0),
            raw_size: u32_at(section, 16).unwrap_or(0),
            raw_pointer: u32_at(section, 20).unwrap_or(0),
        })
        .collect::<Vec<_>>();
    let Some(resource_base) = rva_to_offset(&sections, resource_rva) else {
        return Ok(None);
    };
    let Some(resource) = read_version_resource(
        &mut file,
        metadata.len(),
        resource_base as u64,
        resource_size,
        &sections,
    )?
    else {
        return Ok(None);
    };
    let Some(strings) = parse_version_strings(&resource) else {
        return Ok(None);
    };
    if !is_quany_executable(path, &strings) {
        return Ok(None);
    }
    Ok(Some(ExecutableInfo {
        version: strings.product_version.or(strings.file_version),
    }))
}

fn read_range(file: &mut fs::File, offset: u64, length: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; length];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_resource_directory(
    file: &mut fs::File,
    offset: u64,
    limit: u64,
) -> io::Result<Option<Vec<u8>>> {
    if offset.checked_add(16).is_none_or(|end| end > limit) {
        return Ok(None);
    }
    let header = read_range(file, offset, 16)?;
    let count =
        u16_at(&header, 12).unwrap_or(0) as usize + u16_at(&header, 14).unwrap_or(0) as usize;
    let Some(length) = count
        .checked_mul(8)
        .and_then(|entries| entries.checked_add(16))
    else {
        return Ok(None);
    };
    if offset
        .checked_add(length as u64)
        .is_none_or(|end| end > limit)
    {
        return Ok(None);
    }
    Ok(Some(read_range(file, offset, length)?))
}

fn read_version_resource(
    file: &mut fs::File,
    file_len: u64,
    base: u64,
    size: u32,
    sections: &[Section],
) -> io::Result<Option<Vec<u8>>> {
    let Some(limit) = base
        .checked_add(u64::from(size))
        .map(|end| end.min(file_len))
    else {
        return Ok(None);
    };
    let Some(root) = read_resource_directory(file, base, limit)? else {
        return Ok(None);
    };
    let Some(type_offset) = version_directory(&root, 0, root.len()) else {
        return Ok(None);
    };
    let Some(type_at) = base.checked_add(u64::from(type_offset & 0x7fff_ffff)) else {
        return Ok(None);
    };
    let Some(type_dir) = read_resource_directory(file, type_at, limit)? else {
        return Ok(None);
    };
    let Some(name_offset) = first_resource_entry(&type_dir, 0, type_dir.len()) else {
        return Ok(None);
    };
    let Some(name_at) = base.checked_add(u64::from(name_offset & 0x7fff_ffff)) else {
        return Ok(None);
    };
    let Some(name_dir) = read_resource_directory(file, name_at, limit)? else {
        return Ok(None);
    };
    let Some(language_offset) = first_resource_entry(&name_dir, 0, name_dir.len()) else {
        return Ok(None);
    };
    let Some(language_at) = base.checked_add(u64::from(language_offset & 0x7fff_ffff)) else {
        return Ok(None);
    };
    let Some(language_dir) = read_resource_directory(file, language_at, limit)? else {
        return Ok(None);
    };
    let Some(data_entry) = first_resource_entry(&language_dir, 0, language_dir.len()) else {
        return Ok(None);
    };
    if data_entry & 0x8000_0000 != 0 {
        return Ok(None);
    }
    let Some(entry_at) = base.checked_add(u64::from(data_entry)) else {
        return Ok(None);
    };
    if entry_at.checked_add(16).is_none_or(|end| end > limit) {
        return Ok(None);
    }
    let entry = read_range(file, entry_at, 16)?;
    let Some(data_rva) = u32_at(&entry, 0) else {
        return Ok(None);
    };
    let Some(data_size) = u32_at(&entry, 4).map(|value| value as usize) else {
        return Ok(None);
    };
    if data_size == 0 || data_size > MAX_VERSION_BLOCK {
        return Ok(None);
    }
    let Some(data_offset) = rva_to_offset(sections, data_rva) else {
        return Ok(None);
    };
    if (data_offset as u64)
        .checked_add(data_size as u64)
        .is_none_or(|end| end > file_len)
    {
        return Ok(None);
    }
    Ok(Some(read_range(file, data_offset as u64, data_size)?))
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

fn path_key(path: &Path) -> String {
    dunce::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_lowercase()
}

fn display_path(path: &Path) -> String {
    dunce::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

/// True when `child` is `parent` itself or lives inside it, compared case-insensitively.
fn lies_within(parent: &Path, child: &Path) -> bool {
    let parent = path_key(parent);
    let child = path_key(child);
    child == parent
        || child
            .strip_prefix(&parent)
            .is_some_and(|rest| rest.starts_with('\\') || rest.starts_with('/'))
}

/// True when either path contains the other (or both point at the same location).
fn paths_overlap(left: &Path, right: &Path) -> bool {
    lies_within(left, right) || lies_within(right, left)
}

fn modified_secs(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_secs())
}

fn is_data_dir(path: &Path) -> bool {
    let named = path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(DATA_FOLDER));
    named && host_data_marker(path)
}

/// At least one file only a QuanY library ever writes must be present.
fn host_data_marker(path: &Path) -> bool {
    DATA_MARKERS.iter().any(|marker| path.join(marker).exists())
}

fn is_reparse_point(path: &Path) -> bool {
    // FILE_ATTRIBUTE_REPARSE_POINT: junctions and symlinks must never be followed.
    fs::symlink_metadata(path)
        .map(|metadata| metadata.file_attributes() & 0x400 != 0)
        .unwrap_or(true)
}

fn sqlite_counts(database: &Path) -> Option<(u64, u64)> {
    // Read-only, no mutex: the host must never write, migrate or create a WAL in an old library.
    let connection = rusqlite::Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    connection
        .query_row(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN path IS NULL THEN 1 ELSE 0 END), 0) FROM documents",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()
}

fn directory_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut visited = 0usize;
    let mut stack = vec![path.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_DATA_ENTRIES {
                return total;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if let Ok(metadata) = entry.metadata() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    total
}

fn inspect_data_dir(path: &Path) -> LegacyDataInfo {
    let database = path.join("quany.sqlite3");
    let counts = sqlite_counts(&database);
    let drafts = path.join("drafts");
    let drafts_file_count = fs::read_dir(&drafts)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| {
                    let name = entry.file_name().to_string_lossy().to_lowercase();
                    name.ends_with(".txt") || name.ends_with(".md")
                })
                .count() as u64
        })
        .unwrap_or(0);
    LegacyDataInfo {
        path: display_path(path),
        size_bytes: directory_size(path),
        has_database: database.is_file(),
        document_count: counts.map(|(documents, _)| documents),
        unsaved_draft_count: counts.map(|(_, drafts)| drafts),
        drafts_file_count,
    }
}

fn orphan_candidate(path: &Path) -> LegacyCandidate {
    LegacyCandidate {
        id: path_key(path),
        kind: LegacyKind::OrphanData,
        exe_path: None,
        version: None,
        exe_size_bytes: None,
        modified_secs: None,
        data_dir: Some(inspect_data_dir(path)),
        running_pids: Vec::new(),
        sources: vec!["scan".to_owned()],
        registry_refs: Vec::new(),
    }
}

fn candidate_kind(executable: &Path) -> LegacyKind {
    let installed = executable.parent().is_some_and(|folder| {
        folder.join("uninstall.exe").is_file() || folder.join("bin").join("quany.exe").is_file()
    });
    if installed {
        LegacyKind::OtherInstall
    } else {
        LegacyKind::Portable
    }
}

/// Stable presentation order: real programs first, orphan data last.
fn kind_rank(kind: &LegacyKind) -> u8 {
    match kind {
        LegacyKind::Portable => 0,
        LegacyKind::OtherInstall => 1,
        LegacyKind::BrokenReference => 2,
        LegacyKind::OrphanData => 3,
    }
}

fn push_unique(values: &mut Vec<String>, value: String) {
    if !values.iter().any(|existing| existing == &value) {
        values.push(value);
    }
}

fn push_unique_pid(values: &mut Vec<u32>, pid: u32) {
    if !values.contains(&pid) {
        values.push(pid);
        values.sort_unstable();
    }
}

struct Scanner {
    current_exe: PathBuf,
    current_dir: PathBuf,
    data_dir: PathBuf,
    deadline: Instant,
    visited: usize,
    capped: bool,
    candidates: BTreeMap<String, LegacyCandidate>,
    data_dirs: Vec<PathBuf>,
    warnings: Vec<String>,
}

impl Scanner {
    fn new(current_exe: PathBuf, data_dir: PathBuf) -> Self {
        let current_dir = current_exe
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        Self {
            current_exe,
            current_dir,
            data_dir,
            deadline: Instant::now() + SCAN_BUDGET,
            visited: 0,
            capped: false,
            candidates: BTreeMap::new(),
            data_dirs: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// Never report the running build, its installation folder, the live data directory,
    /// or any ancestor directory containing them.
    fn protected(&self, path: &Path) -> bool {
        paths_overlap(&self.current_exe, path)
            || paths_overlap(&self.current_dir, path)
            || paths_overlap(&self.data_dir, path)
    }

    fn merge(
        &mut self,
        path: &Path,
        source: &str,
        registry: Option<String>,
        pids: &[u32],
        info: &ExecutableInfo,
    ) {
        let id = path_key(path);
        let kind = candidate_kind(path);
        let display = display_path(path);
        let sibling_data = path
            .parent()
            .map(|parent| parent.join(DATA_FOLDER))
            .filter(|folder| !self.protected(folder) && is_data_dir(folder));
        let entry = self
            .candidates
            .entry(id.clone())
            .or_insert_with(|| LegacyCandidate {
                id: id.clone(),
                kind: kind.clone(),
                exe_path: Some(display.clone()),
                version: None,
                exe_size_bytes: None,
                modified_secs: None,
                data_dir: None,
                running_pids: Vec::new(),
                sources: Vec::new(),
                registry_refs: Vec::new(),
            });
        entry.kind = kind;
        if entry.exe_path.is_none() {
            entry.exe_path = Some(display);
        }
        if let Some(reference) = registry {
            push_unique(&mut entry.registry_refs, reference);
        }
        push_unique(&mut entry.sources, source.to_owned());
        for pid in pids {
            push_unique_pid(&mut entry.running_pids, *pid);
        }
        entry.version.clone_from(&info.version);
        entry.exe_size_bytes = fs::metadata(path).ok().map(|metadata| metadata.len());
        entry.modified_secs = modified_secs(path);
        if entry.data_dir.is_none() {
            // A copy found through the registry was never walked, so its library is read here.
            if let Some(folder) = sibling_data {
                entry.data_dir = Some(inspect_data_dir(&folder));
            }
        }
    }

    fn add_executable(
        &mut self,
        path: &Path,
        source: &str,
        registry: Option<String>,
        pids: &[u32],
    ) {
        if self.protected(path) || !path.is_file() {
            return;
        }
        // Only files that identify themselves as a QuanY GUI build are candidates; the resource
        // read is the expensive part, so it happens exactly once per path.
        let Ok(Some(info)) = read_executable(path) else {
            return;
        };
        self.merge(path, source, registry, pids, &info);
    }

    fn add_broken_reference(&mut self, executable: &str, registry: String) {
        let path = PathBuf::from(executable);
        if self.protected(&path) {
            return;
        }
        let id = path_key(&path);
        let entry = self
            .candidates
            .entry(id)
            .or_insert_with(|| LegacyCandidate {
                id: path_key(&path),
                kind: LegacyKind::BrokenReference,
                exe_path: Some(executable.to_owned()),
                version: None,
                exe_size_bytes: None,
                modified_secs: None,
                data_dir: None,
                running_pids: Vec::new(),
                sources: Vec::new(),
                registry_refs: Vec::new(),
            });
        push_unique(&mut entry.registry_refs, registry);
        push_unique(&mut entry.sources, "registry".to_owned());
    }

    fn note_data_dir(&mut self, path: &Path) {
        if self.protected(path) || !is_data_dir(path) {
            return;
        }
        let key = path_key(path);
        if !self.data_dirs.iter().any(|known| path_key(known) == key) {
            self.data_dirs.push(path.to_path_buf());
        }
    }

    fn budget_exhausted(&mut self) -> bool {
        if self.capped {
            return true;
        }
        if self.visited > MAX_SCAN_ENTRIES {
            self.capped = true;
            push_unique(
                &mut self.warnings,
                tr(
                    "扫描达到 50000 个条目上限，结果可能不完整。",
                    "The scan stopped after 50,000 entries; results may be incomplete.",
                )
                .to_owned(),
            );
        } else if Instant::now() >= self.deadline {
            self.capped = true;
            push_unique(
                &mut self.warnings,
                tr(
                    "扫描超过 20 秒已提前结束，结果可能不完整。",
                    "The scan passed 20 seconds and stopped early; results may be incomplete.",
                )
                .to_owned(),
            );
        }
        self.capped
    }

    fn scan_directory(&mut self, root: &Path, max_depth: usize) {
        if !root.is_dir() {
            return;
        }
        let mut stack = vec![(root.to_path_buf(), 0usize)];
        while let Some((directory, depth)) = stack.pop() {
            if self.budget_exhausted() {
                return;
            }
            let Ok(entries) = fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                self.visited += 1;
                if self.budget_exhausted() {
                    return;
                }
                let path = entry.path();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                let lower = name.to_lowercase();
                if file_type.is_dir() {
                    if is_reparse_point(&path) {
                        continue;
                    }
                    if name.eq_ignore_ascii_case(DATA_FOLDER) {
                        self.note_data_dir(&path);
                        continue;
                    }
                    if SKIPPED_DIRECTORIES.contains(&lower.as_str()) {
                        continue;
                    }
                    if depth < max_depth {
                        stack.push((path, depth + 1));
                    }
                } else if file_type.is_file() {
                    if !lower.ends_with(".exe")
                        || !(text_names_quany(&name) || text_names_quany(&lower))
                        || lower.contains("setup")
                        || lower.contains("uninstall")
                        || lower.contains("unins0")
                    {
                        continue;
                    }
                    self.add_executable(&path, "scan", None, &[]);
                }
            }
        }
    }

    fn attach_data_dirs(&mut self) {
        let data_dirs = std::mem::take(&mut self.data_dirs);
        for directory in data_dirs {
            let parent = directory.parent().map(path_key);
            let owner = self.candidates.values_mut().find(|candidate| {
                candidate
                    .exe_path
                    .as_deref()
                    .map(Path::new)
                    .and_then(Path::parent)
                    .is_some_and(|folder| Some(path_key(folder)) == parent)
            });
            if let Some(candidate) = owner {
                if candidate.data_dir.is_none() {
                    candidate.data_dir = Some(inspect_data_dir(&directory));
                }
            } else {
                let candidate = orphan_candidate(&directory);
                self.candidates
                    .entry(candidate.id.clone())
                    .or_insert(candidate);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Processes and the Recycle Bin (native Win32 / COM, never spawning PowerShell)
// ---------------------------------------------------------------------------

fn is_quany_process_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("quany") || name.contains("泉涌") || name.contains("笺记")
}

/// The running QuanY processes, never including this one.
fn running_processes() -> Vec<(u32, String)> {
    use winsafe::co;

    let Ok(mut snapshot) =
        winsafe::HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None)
    else {
        return Vec::new();
    };
    let current_pid = std::process::id();
    let mut found = Vec::new();
    for entry in snapshot.iter_processes() {
        let Ok(entry) = entry else { continue };
        let pid = entry.th32ProcessID;
        if pid == 0 || pid == current_pid {
            continue;
        }
        let exe_name = entry.szExeFile();
        if !is_quany_process_name(&exe_name) {
            continue;
        }
        let Ok(process) =
            winsafe::HPROCESS::OpenProcess(co::PROCESS::QUERY_LIMITED_INFORMATION, false, pid)
        else {
            continue;
        };
        let Ok(full_path) = process.QueryFullProcessImageName(co::PROCESS_NAME::WIN32) else {
            continue;
        };
        let trimmed = full_path.trim().to_owned();
        if !trimmed.is_empty() {
            found.push((pid, trimmed));
        }
    }
    found
}

fn pids_for_executable(executable: &Path) -> Vec<u32> {
    let mut pids: Vec<u32> = running_processes()
        .into_iter()
        .filter(|(_, path)| association::same_executable(Path::new(path), executable))
        .map(|(pid, _)| pid)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

fn process_alive(pid: u32) -> bool {
    use winsafe::co;

    let Ok(process) = winsafe::HPROCESS::OpenProcess(co::PROCESS::SYNCHRONIZE, false, pid) else {
        return false;
    };
    matches!(process.WaitForSingleObject(Some(0)), Ok(co::WAIT::TIMEOUT))
}

fn wait_until_exited(pids: &[u32], budget: Duration) {
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline && pids.iter().any(|&pid| process_alive(pid)) {
        thread::sleep(Duration::from_millis(100));
    }
}

fn stop_processes(pids: &[u32], expected_executable: &Path) -> io::Result<()> {
    use winsafe::co;

    let current_pid = std::process::id();
    let targets: Vec<u32> = pids
        .iter()
        .copied()
        .filter(|&pid| pid != 0 && pid != current_pid)
        .collect();
    if targets.is_empty() {
        return Ok(());
    }
    let target_set: HashSet<u32> = targets.iter().copied().collect();

    // Ask every top-level window owned by the legacy process to close cleanly first.
    let _ = winsafe::EnumWindows(|hwnd| {
        let (_, owner_pid) = hwnd.GetWindowThreadProcessId();
        if target_set.contains(&owner_pid) {
            quany_win::post_wm_close(hwnd.ptr() as isize);
        }
        true
    });
    wait_until_exited(&targets, Duration::from_secs(2));

    // Any process still alive after the grace window is terminated via Win32 directly.
    for &pid in &targets {
        if !process_alive(pid) {
            continue;
        }
        if let Ok(process) = winsafe::HPROCESS::OpenProcess(
            co::PROCESS::TERMINATE
                | co::PROCESS::SYNCHRONIZE
                | co::PROCESS::QUERY_LIMITED_INFORMATION,
            false,
            pid,
        ) {
            let Ok(image_path) = process.QueryFullProcessImageName(co::PROCESS_NAME::WIN32) else {
                continue;
            };
            if !association::same_executable(Path::new(image_path.trim()), expected_executable) {
                continue;
            }
            let _ = process.TerminateProcess(1);
            let _ = process.WaitForSingleObject(Some(2000));
        }
    }
    Ok(())
}

/// The only deletion primitive in this module: Windows Shell's native `IFileOperation` Recycle Bin
/// API, run on a dedicated STA thread so COM never collides with Tauri/WebView2.
fn move_to_recycle_bin(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path).is_err() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The path no longer exists",
        ));
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()?.join(path)
    };
    let target = dunce::simplified(&absolute).to_string_lossy().into_owned();

    let handle = thread::spawn(move || -> io::Result<()> {
        use winsafe::{co, prelude::*};

        let _com =
            winsafe::CoInitializeEx(co::COINIT::APARTMENTTHREADED | co::COINIT::DISABLE_OLE1DDE)
                .map_err(|error| io::Error::other(error.to_string()))?;
        let op = winsafe::CoCreateInstance::<winsafe::IFileOperation>(
            &co::CLSID::FileOperation,
            None::<&winsafe::IUnknown>,
            co::CLSCTX::ALL,
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        op.SetOperationFlags(co::FOF::ALLOWUNDO | co::FOF::NO_UI)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let item = winsafe::SHCreateItemFromParsingName::<winsafe::IShellItem>(
            &target,
            None::<&winsafe::IBindCtx>,
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        op.DeleteItem(&item, None)
            .map_err(|error| io::Error::other(error.to_string()))?;
        op.PerformOperations()
            .map_err(|error| io::Error::other(error.to_string()))?;
        if op
            .GetAnyOperationsAborted()
            .map_err(|error| io::Error::other(error.to_string()))?
        {
            return Err(io::Error::other("Recycle Bin operation was aborted"));
        }
        Ok(())
    });
    handle
        .join()
        .map_err(|_| io::Error::other("Recycle Bin worker panicked"))?
}

// ---------------------------------------------------------------------------
// Scanning
// ---------------------------------------------------------------------------

fn scan_roots(request: &LegacyScanRequest) -> Vec<(PathBuf, usize)> {
    let mut roots = Vec::new();
    let push = |path: Option<PathBuf>, depth: usize, roots: &mut Vec<(PathBuf, usize)>| {
        if let Some(path) = path.filter(|path| path.is_dir()) {
            if !roots
                .iter()
                .any(|(known, _)| path_key(known) == path_key(&path))
            {
                roots.push((path, depth));
            }
        }
    };
    if request.include_common_dirs {
        let local = env::var_os("LOCALAPPDATA").map(PathBuf::from);
        push(dirs::desktop_dir(), usize::MAX, &mut roots);
        push(dirs::download_dir(), usize::MAX, &mut roots);
        push(dirs::document_dir(), usize::MAX, &mut roots);
        push(dirs::home_dir(), 1, &mut roots);
        push(
            local.as_ref().map(|path| path.join("Programs")),
            2,
            &mut roots,
        );
        push(local.as_ref().map(|path| path.join("泉涌")), 2, &mut roots);
    }
    for directory in &request.extra_dirs {
        push(Some(PathBuf::from(directory)), usize::MAX, &mut roots);
    }
    roots
}

fn scan(
    request: &LegacyScanRequest,
    data_dir: &Path,
    version: &str,
) -> io::Result<LegacyScanReport> {
    let current_exe = env::current_exe()?;
    let mut scanner = Scanner::new(current_exe.clone(), data_dir.to_path_buf());

    let autostart = standby::inspect_autostart_for(&current_exe)?;
    let residuals = association::inspect_association_residuals(&current_exe);

    // Registry references first: they are what the user actually sees failing at sign-in.
    for entry in autostart
        .current_entry
        .iter()
        .chain(autostart.legacy_entries.iter())
    {
        if entry.points_to_current {
            continue;
        }
        let reference = format!("{}:{}", entry.source, entry.location);
        match entry.executable.as_deref() {
            Some(executable) if entry.executable_exists => {
                scanner.add_executable(Path::new(executable), "autostart", Some(reference), &[]);
            }
            Some(executable) => scanner.add_broken_reference(executable, reference),
            None => (),
        }
    }
    for residual in &residuals {
        match residual.executable.as_deref() {
            Some(executable) if residual.executable_exists => {
                scanner.add_executable(
                    Path::new(executable),
                    "association",
                    Some(residual.registry_key.clone()),
                    &[],
                );
            }
            Some(executable) => {
                scanner.add_broken_reference(executable, residual.registry_key.clone())
            }
            None => (),
        }
    }

    // Running copies, including one started from a folder nobody scanned.
    let running = running_processes();
    for (pid, executable) in &running {
        scanner.add_executable(Path::new(executable), "process", None, &[*pid]);
    }

    let max_depth = request.max_depth.unwrap_or(4).clamp(1, 8);
    let roots = scan_roots(request);
    for (root, depth) in &roots {
        let limit = if *depth == usize::MAX {
            max_depth
        } else {
            (*depth).min(max_depth).max(1)
        };
        scanner.scan_directory(root, limit);
    }
    scanner.attach_data_dirs();
    scanner.budget_exhausted();

    let mut items: Vec<LegacyCandidate> = scanner.candidates.into_values().collect();
    // A candidate whose executable disappeared between discovery and now is a broken reference.
    for item in &mut items {
        if item.kind != LegacyKind::OrphanData
            && item
                .exe_path
                .as_deref()
                .map(Path::new)
                .is_some_and(|path| !path.exists())
        {
            item.kind = LegacyKind::BrokenReference;
        }
    }
    items.sort_by(|left, right| {
        kind_rank(&left.kind)
            .cmp(&kind_rank(&right.kind))
            .then_with(|| left.exe_path.cmp(&right.exe_path))
    });

    Ok(LegacyScanReport {
        current_exe: current_exe.display().to_string(),
        current_version: version.to_owned(),
        scanned_roots: roots.iter().map(|(root, _)| display_path(root)).collect(),
        items,
        autostart,
        association_stale_refs: residuals,
        warnings: scanner.warnings,
    })
}

// ---------------------------------------------------------------------------
// Cleanup
// ---------------------------------------------------------------------------

fn empty_status(current_exe: &Path) -> standby::AutostartStatus {
    standby::AutostartStatus {
        enabled: false,
        state: standby::AutostartState::Disabled,
        current_executable: current_exe.display().to_string(),
        current_entry: None,
        legacy_entries: Vec::new(),
    }
}

fn protected_target(path: &Path, current_exe: &Path, data_dir: &Path) -> bool {
    let current_dir = current_exe.parent().unwrap_or(current_exe);
    paths_overlap(current_exe, path)
        || paths_overlap(current_dir, path)
        || paths_overlap(data_dir, path)
}

fn validate_target(
    target: &LegacyCleanupTarget,
    current_exe: &Path,
    data_dir: &Path,
) -> io::Result<(Option<PathBuf>, Option<PathBuf>)> {
    let executable = target.exe_path.as_deref().map(PathBuf::from);
    let folder = target.data_dir_path.as_deref().map(PathBuf::from);
    if executable.is_none() && folder.is_none() {
        return Err(io::Error::other(tr(
            "该条目没有可清理的路径。",
            "This entry has no path to clean.",
        )));
    }
    if let Some(path) = &executable {
        if protected_target(path, current_exe, data_dir) {
            return Err(io::Error::other(tr(
                "拒绝清理当前运行的泉涌或其数据目录。",
                "Refused to clean the running QuanY or its own data folder.",
            )));
        }
        if path.exists() && read_executable(path)?.is_none() {
            return Err(io::Error::other(tr(
                "该文件不是泉涌 GUI 程序，已拒绝清理。",
                "That file is not a QuanY GUI build, so it was left alone.",
            )));
        }
    }
    if let Some(path) = &folder {
        if protected_target(path, current_exe, data_dir) {
            return Err(io::Error::other(tr(
                "拒绝清理当前运行的泉涌或其数据目录。",
                "Refused to clean the running QuanY or its own data folder.",
            )));
        }
        if target.delete_data_dir && path.exists() && !is_data_dir(path) {
            return Err(io::Error::other(tr(
                "目标目录不是有效的 QuanY-Data 稿本目录，已拒绝清理。",
                "That folder is not a valid QuanY-Data library, so it was left alone.",
            )));
        }
    }
    Ok((executable, folder))
}

fn clean_one(
    target: &LegacyCleanupTarget,
    current_exe: &Path,
    data_dir: &Path,
    can_repoint: bool,
    result: &mut LegacyCleanupItemResult,
) -> io::Result<()> {
    let (executable, folder) = validate_target(target, current_exe, data_dir)?;

    if target.stop_running {
        if let Some(path) = &executable {
            let pids = pids_for_executable(path);
            if !pids.is_empty() {
                stop_processes(&pids, path)?;
                result.stopped_pids = pids;
            }
        }
    }

    if let Some(path) = &executable {
        if path.exists() {
            move_to_recycle_bin(path)?;
            result.trashed_paths.push(display_path(path));
        }
    }
    if target.delete_data_dir {
        if let Some(path) = &folder {
            if path.exists() {
                move_to_recycle_bin(path)?;
                result.trashed_paths.push(display_path(path));
            }
        }
    }

    if let Some(path) = &executable {
        let mut cleaned = standby::remove_autostart_entries_for_exe(path)?;
        cleaned.extend(association::clean_stale_associations_for_exe(
            path,
            current_exe,
            can_repoint,
        )?);
        result.cleaned_registry_refs = cleaned;
    }
    Ok(())
}

fn cleanup(
    targets: &[LegacyCleanupTarget],
    data_dir: &Path,
    can_repoint: bool,
) -> LegacyCleanupReport {
    let current_exe = env::current_exe().unwrap_or_default();
    let mut results = Vec::new();
    for target in targets {
        let mut result = LegacyCleanupItemResult {
            id: target.id.clone(),
            ok: true,
            trashed_paths: Vec::new(),
            stopped_pids: Vec::new(),
            cleaned_registry_refs: Vec::new(),
            error: None,
        };
        if let Err(error) = clean_one(target, &current_exe, data_dir, can_repoint, &mut result) {
            result.ok = false;
            result.error = Some(error.to_string());
        }
        results.push(result);
    }
    let autostart =
        standby::inspect_autostart_for(&current_exe).unwrap_or_else(|_| empty_status(&current_exe));
    LegacyCleanupReport {
        results,
        autostart,
        association_stale_refs: association::inspect_association_residuals(&current_exe),
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command(rename_all = "snake_case")]
pub async fn scan_legacy_installations(
    window: WebviewWindow,
    profile: State<'_, crate::runtime::RuntimeProfile>,
    request: LegacyScanRequest,
) -> Result<LegacyScanReport, String> {
    crate::windows::require_app_window(&window)?;
    let version = window.package_info().version.to_string();
    let data_dir = profile.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || scan(&request, &data_dir, &version))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn cleanup_legacy_installations(
    app: AppHandle,
    window: WebviewWindow,
    profile: State<'_, crate::runtime::RuntimeProfile>,
    targets: Vec<LegacyCleanupTarget>,
) -> Result<LegacyCleanupReport, String> {
    crate::windows::require_app_window(&window)?;
    let data_dir = profile.data_dir.clone();
    let can_repoint = profile.capabilities.file_association;
    let report =
        tauri::async_runtime::spawn_blocking(move || cleanup(&targets, &data_dir, can_repoint))
            .await
            .map_err(|error| error.to_string())?;
    if report
        .results
        .iter()
        .any(|result| !result.cleaned_registry_refs.is_empty())
    {
        app.emit("standby-changed", ())
            .map_err(|error| error.to_string())?;
    }
    Ok(report)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn reveal_legacy_path(window: WebviewWindow, path: String) -> Result<(), String> {
    crate::windows::require_app_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let path = PathBuf::from(path);
        if !path.exists() {
            return Err(io::Error::other(tr(
                "该路径已不存在。",
                "That path no longer exists.",
            )));
        }
        crate::commands::explorer(&path, path.is_file())
            .map_err(|error| io::Error::other(error.to_string()))
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
        if let Some(slot) = bytes.get_mut(offset..offset + 2) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
    }

    fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
        if let Some(slot) = bytes.get_mut(offset..offset + 4) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
    }

    fn pad_to_four(buffer: &mut Vec<u8>) {
        while buffer.len() % 4 != 0 {
            buffer.push(0);
        }
    }

    fn version_block(
        key: &str,
        value: &[u8],
        value_type: u16,
        value_units: u16,
        children: &[u8],
    ) -> Vec<u8> {
        let mut buffer = vec![0u8; 6];
        for unit in key.encode_utf16() {
            buffer.extend_from_slice(&unit.to_le_bytes());
        }
        buffer.extend_from_slice(&0u16.to_le_bytes());
        pad_to_four(&mut buffer);
        buffer.extend_from_slice(value);
        pad_to_four(&mut buffer);
        buffer.extend_from_slice(children);
        pad_to_four(&mut buffer);
        let length = u16::try_from(buffer.len()).expect("fixture fits in a version block");
        buffer[0..2].copy_from_slice(&length.to_le_bytes());
        buffer[2..4].copy_from_slice(&value_units.to_le_bytes());
        buffer[4..6].copy_from_slice(&value_type.to_le_bytes());
        buffer
    }

    fn string_block(key: &str, value: &str) -> Vec<u8> {
        let units: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes: Vec<u8> = units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        version_block(
            key,
            &bytes,
            1,
            u16::try_from(units.len()).expect("short fixture string"),
            &[],
        )
    }

    fn version_data(product: &str, company: &str, version: &str) -> Vec<u8> {
        let mut fixed = vec![0u8; 52];
        put_u32(&mut fixed, 0, 0xFEEF04BD);
        put_u32(&mut fixed, 8, 0x0002_0002);
        put_u32(&mut fixed, 16, 0x0002_0002);
        let strings = [
            ("ProductName", product),
            ("CompanyName", company),
            ("ProductVersion", version),
            ("FileDescription", product),
        ]
        .into_iter()
        .map(|(key, value)| string_block(key, value))
        .collect::<Vec<_>>()
        .concat();
        let table = version_block("040904B0", &[], 1, 0, &strings);
        let string_file_info = version_block("StringFileInfo", &[], 1, 0, &table);
        version_block("VS_VERSION_INFO", &fixed, 0, 52, &string_file_info)
    }

    /// A minimal PE32+ image with one `.rsrc` section holding the version resource.
    fn pe_fixture(subsystem: u16, version: &[u8]) -> Vec<u8> {
        let raw = 0x200usize;
        let resource_size = 0x80 + version.len();
        let raw_size = (resource_size + 0x1ff) & !0x1ff;
        let mut file = vec![0u8; raw + raw_size];
        file[0..2].copy_from_slice(b"MZ");
        put_u32(&mut file, 0x3c, 0x40);
        file[0x40..0x44].copy_from_slice(b"PE\0\0");
        put_u16(&mut file, 0x44, 0x8664);
        put_u16(&mut file, 0x46, 1);
        put_u16(&mut file, 0x54, 240);
        let optional = 0x58usize;
        put_u16(&mut file, optional, 0x20b);
        put_u16(&mut file, optional + 68, subsystem);
        put_u32(&mut file, optional + 108, 16);
        put_u32(&mut file, optional + 128, 0x1000);
        put_u32(
            &mut file,
            optional + 132,
            u32::try_from(resource_size).expect("fixture resource fits"),
        );
        let section = optional + 240;
        file[section..section + 5].copy_from_slice(b".rsrc");
        put_u32(
            &mut file,
            section + 8,
            u32::try_from(resource_size).expect("fixture resource fits"),
        );
        put_u32(&mut file, section + 12, 0x1000);
        put_u32(
            &mut file,
            section + 16,
            u32::try_from(raw_size).expect("fixture resource fits"),
        );
        put_u32(&mut file, section + 20, 0x200);

        let base = raw;
        put_u16(&mut file, base + 14, 1);
        put_u32(&mut file, base + 16, 16);
        put_u32(&mut file, base + 20, 0x8000_0020);
        put_u16(&mut file, base + 0x20 + 14, 1);
        put_u32(&mut file, base + 0x30, 1);
        put_u32(&mut file, base + 0x34, 0x8000_0040);
        put_u16(&mut file, base + 0x40 + 14, 1);
        put_u32(&mut file, base + 0x50, 0x409);
        put_u32(&mut file, base + 0x54, 0x60);
        put_u32(&mut file, base + 0x60, 0x1080);
        put_u32(
            &mut file,
            base + 0x64,
            u32::try_from(version.len()).expect("fixture version fits"),
        );
        file[base + 0x80..base + 0x80 + version.len()].copy_from_slice(version);
        file
    }

    #[test]
    fn a_gui_build_with_the_real_version_fields_is_recognised() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("QuanY.exe");
        fs::write(
            &exe,
            pe_fixture(2, &version_data("泉涌", "la8garlic", "2.2.0")),
        )?;
        let info = read_executable(&exe)?.expect("recognised as QuanY");
        assert_eq!(info.version.as_deref(), Some("2.2.0"));
        Ok(())
    }

    #[test]
    fn console_builds_and_installers_are_excluded() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let console = dir.path().join("quany-cli.exe");
        fs::write(
            &console,
            pe_fixture(3, &version_data("泉涌", "la8garlic", "2.2.0")),
        )?;
        assert_eq!(read_executable(&console)?, None);

        let setup = dir.path().join("QuanY-Setup.exe");
        fs::write(
            &setup,
            pe_fixture(2, &version_data("泉涌", "la8garlic", "2.2.0")),
        )?;
        assert_eq!(read_executable(&setup)?, None);
        Ok(())
    }

    #[test]
    fn unrelated_guis_are_excluded() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let other = dir.path().join("QuanY.exe");
        fs::write(
            &other,
            pe_fixture(2, &version_data("Other Tool", "Example Corp", "1.0.0")),
        )?;
        assert_eq!(read_executable(&other)?, None);
        Ok(())
    }

    #[test]
    fn only_a_real_quany_data_folder_is_a_cleanup_target() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let current = dir.path().join("Program Files").join("QuanY.exe");
        fs::create_dir_all(current.parent().expect("fixture folder"))?;
        fs::write(&current, b"MZ")?;
        let data = dir.path().join("data");
        fs::create_dir_all(&data)?;

        let own = LegacyCleanupTarget {
            id: "own".into(),
            exe_path: Some(current.display().to_string()),
            data_dir_path: None,
            delete_data_dir: false,
            stop_running: false,
        };
        assert!(validate_target(&own, &current, &data).is_err());

        let folder = dir.path().join("notes");
        fs::create_dir_all(&folder)?;
        let stray = LegacyCleanupTarget {
            id: "stray".into(),
            exe_path: None,
            data_dir_path: Some(folder.display().to_string()),
            delete_data_dir: true,
            stop_running: false,
        };
        assert!(validate_target(&stray, &current, &data).is_err());
        Ok(())
    }

    #[test]
    fn a_quany_data_folder_reports_its_drafts_and_database_read_only() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("QuanY-Data");
        let drafts = folder.join("drafts");
        fs::create_dir_all(&drafts)?;
        fs::write(drafts.join("one.txt"), b"hello")?;
        fs::write(drafts.join("two.md"), b"world")?;
        fs::write(drafts.join("three.log"), b"ignored")?;
        let database = folder.join("quany.sqlite3");
        {
            let connection = rusqlite::Connection::open(&database)
                .map_err(|error| io::Error::other(error.to_string()))?;
            connection
                .execute_batch(
                    "CREATE TABLE documents (id INTEGER PRIMARY KEY, path TEXT);
                     INSERT INTO documents (path) VALUES ('C:\\one.txt');
                     INSERT INTO documents (path) VALUES (NULL);",
                )
                .map_err(|error| io::Error::other(error.to_string()))?;
        }

        let info = inspect_data_dir(&folder);
        assert!(info.has_database);
        assert_eq!(info.drafts_file_count, 2);
        assert_eq!(info.document_count, Some(2));
        assert_eq!(info.unsaved_draft_count, Some(1));

        let candidate = orphan_candidate(&folder);
        assert_eq!(candidate.kind, LegacyKind::OrphanData);
        assert_eq!(
            candidate
                .data_dir
                .as_ref()
                .map(|data| data.drafts_file_count),
            Some(2)
        );
        Ok(())
    }

    #[test]
    fn fixed_versions_drop_a_zero_build_field() {
        assert_eq!(format_fixed_version(0x0002_0002, 0), "2.2.0");
        assert_eq!(format_fixed_version(0x0003_0002, 0x0001_0000), "3.2.1");
    }

    /// Mimic real `rc.exe` / `tauri-build` output: `wLength` does NOT include trailing inter-sibling
    /// 4-byte padding, and empty strings like `LegalTrademarks = ""` end on a 2-byte boundary.
    fn unpadded_string_block(key: &str, value: &str) -> Vec<u8> {
        let mut buffer = vec![0u8; 6];
        for unit in key.encode_utf16() {
            buffer.extend_from_slice(&unit.to_le_bytes());
        }
        buffer.extend_from_slice(&0u16.to_le_bytes());
        let value_units = if value.is_empty() {
            0u16
        } else {
            pad_to_four(&mut buffer);
            let units: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
            for unit in &units {
                buffer.extend_from_slice(&unit.to_le_bytes());
            }
            u16::try_from(units.len()).expect("short fixture string")
        };
        let length = u16::try_from(buffer.len()).expect("fixture fits in a version block");
        buffer[0..2].copy_from_slice(&length.to_le_bytes());
        buffer[2..4].copy_from_slice(&value_units.to_le_bytes());
        buffer[4..6].copy_from_slice(&1u16.to_le_bytes());
        buffer
    }

    #[test]
    fn real_rc_style_unpadded_version_blocks_and_empty_strings_parse() -> io::Result<()> {
        let mut fixed = vec![0u8; 52];
        put_u32(&mut fixed, 0, 0xFEEF04BD);
        put_u32(&mut fixed, 8, 0x0003_0002);
        put_u32(&mut fixed, 12, 0x0001_0000);
        put_u32(&mut fixed, 16, 0x0003_0002);
        put_u32(&mut fixed, 20, 0x0001_0000);

        let mut strings = Vec::new();
        for (key, value) in [
            ("Comments", ""),
            ("LegalTrademarks", ""), // 6 + 16*2 = 38 bytes (unpadded 2-byte boundary)
            ("CompanyName", "la8garlic"), // odd char count => unpadded wLength
            ("FileDescription", "泉涌"),
            ("OriginalFilename", ""),
            ("ProductName", "泉涌"),
            ("ProductVersion", "3.2.1"),
        ] {
            pad_to_four(&mut strings);
            strings.extend_from_slice(&unpadded_string_block(key, value));
        }
        let table = version_block("000004B0", &[], 1, 0, &strings);
        let string_file_info = version_block("StringFileInfo", &[], 1, 0, &table);
        let version_blob = version_block("VS_VERSION_INFO", &fixed, 0, 52, &string_file_info);

        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("QuanY.exe");
        fs::write(&exe, pe_fixture(2, &version_blob))?;
        let info = read_executable(&exe)?.expect("real rc-style PE must be recognised");
        assert_eq!(info.version.as_deref(), Some("3.2.1"));
        Ok(())
    }

    #[test]
    fn ancestor_directory_of_live_data_or_exe_is_also_protected() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let ancestor = dir.path().join("QuanY-Data");
        let live_data = ancestor.join("nested-live");
        let current = ancestor.join("bin").join("QuanY.exe");
        fs::create_dir_all(&live_data)?;
        fs::create_dir_all(current.parent().expect("bin dir"))?;
        fs::write(&current, b"MZ")?;
        fs::write(ancestor.join("quany.sqlite3"), b"")?;

        let target = LegacyCleanupTarget {
            id: "ancestor".into(),
            exe_path: None,
            data_dir_path: Some(ancestor.display().to_string()),
            delete_data_dir: true,
            stop_running: false,
        };
        assert!(validate_target(&target, &current, &live_data).is_err());
        Ok(())
    }

    #[test]
    fn process_name_filter_matches_quany_and_legacy_names_only() {
        assert!(is_quany_process_name("quany.exe"));
        assert!(is_quany_process_name("QuanY.Portable.exe"));
        assert!(is_quany_process_name("泉涌.exe"));
        assert!(is_quany_process_name("笺记.exe"));
        assert!(!is_quany_process_name("notepad.exe"));
        assert!(!is_quany_process_name("powershell.exe"));
    }

    #[test]
    fn move_to_recycle_bin_rejects_missing_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist.txt");
        let err = move_to_recycle_bin(&missing).expect_err("missing path must fail");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn running_processes_never_includes_current_process() {
        let current = std::process::id();
        assert!(running_processes().iter().all(|&(pid, _)| pid != current));
    }
}
