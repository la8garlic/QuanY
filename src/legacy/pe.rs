use std::{
    fs,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

const MAX_VERSION_BLOCK: usize = 256 * 1024;
const MAX_EXECUTABLE_BYTES: u64 = 128 * 1024 * 1024;
#[derive(Clone, Debug, Default)]
pub(super) struct VersionStrings {
    pub(super) product_name: Option<String>,
    pub(super) file_description: Option<String>,
    pub(super) company_name: Option<String>,
    pub(super) legal_copyright: Option<String>,
    pub(super) product_version: Option<String>,
    pub(super) file_version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ExecutableInfo {
    pub(super) version: Option<String>,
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

pub(super) fn format_fixed_version(ms: u32, ls: u32) -> String {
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

pub(super) fn read_version_strings(path: &Path) -> io::Result<Option<VersionStrings>> {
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
    Ok(Some(strings))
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
