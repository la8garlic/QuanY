use super::{read_bounded, MAX_DOCUMENT_BYTES};
use crate::{error::Result, language::tr};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};
/// Markdown image assets are limited to a whitelist and a hard size ceiling. Anything that
/// could execute is refused, and SVG is only ever handed out as an inert `image/svg+xml`
/// data URL, which the WebView renders inside `<img>` where scripts cannot run.
pub(super) const ASSET_LIMIT: u64 = 10 * 1024 * 1024;

fn asset_mime(extension: &str) -> Option<&'static str> {
    Some(match extension.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

fn base64(bytes: &[u8], prefix: &str) -> Vec<u8> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(prefix.len() + bytes.len().div_ceil(3) * 4);
    out.extend_from_slice(prefix.as_bytes());
    for chunk in bytes.chunks(3) {
        let triple = (u32::from(chunk[0]) << 16)
            | (u32::from(chunk.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(chunk.get(2).copied().unwrap_or(0));
        out.push(TABLE[(triple >> 18) as usize & 63]);
        out.push(TABLE[(triple >> 12) as usize & 63]);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) as usize & 63]
        } else {
            b'='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple as usize & 63]
        } else {
            b'='
        });
    }
    out
}

/// Resolve a document-relative asset path. Rejects drive letters, absolute paths, UNC prefixes
/// and any `..` segment before the path ever touches the filesystem, then re-checks the
/// canonical result so symlinks cannot escape the document folder either.
pub fn resolve_asset_path(base_dir: &Path, relative: &str) -> Result<PathBuf> {
    let candidate = Path::new(relative);
    if relative.is_empty() || candidate.is_absolute() {
        return Err(tr("图片路径无效。", "Invalid image path.").into());
    }
    if candidate
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(tr("图片路径无效。", "Invalid image path.").into());
    }
    let extension = candidate
        .extension()
        .and_then(|extension| extension.to_str())
        .ok_or(tr("图片路径无效。", "Invalid image path."))?;
    if asset_mime(extension).is_none() {
        return Err(tr("不支持的图片格式。", "Unsupported image format.").into());
    }
    let base = dunce::canonicalize(base_dir)?;
    let resolved = dunce::canonicalize(base.join(candidate))?;
    if !crate::folders::is_within(&resolved, &base) {
        return Err(tr("图片路径无效。", "Invalid image path.").into());
    }
    Ok(resolved)
}

pub fn read_document_asset(base_dir: &Path, relative: &str) -> Result<String> {
    let path = resolve_asset_path(base_dir, relative)?;
    let metadata = fs::metadata(&path)?;
    if !metadata.is_file() {
        return Err(tr("图片不存在。", "The image does not exist.").into());
    }
    if metadata.len() > ASSET_LIMIT {
        return Err(tr(
            "图片超过 10 MiB 上限。",
            "The image exceeds the 10 MiB limit.",
        )
        .into());
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .ok_or(tr("图片路径无效。", "Invalid image path."))?;
    let mime =
        asset_mime(extension).ok_or(tr("不支持的图片格式。", "Unsupported image format."))?;
    let mut bytes = Vec::new();
    // Bound the read itself: the file may grow between the metadata check above and this open,
    // and an unbounded `read_to_end` would then pull the whole thing into memory.
    File::options()
        .read(true)
        .share_mode(1 | 4)
        .open(&path)?
        .take(ASSET_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > ASSET_LIMIT {
        return Err(tr(
            "图片超过 10 MiB 上限。",
            "The image exceeds the 10 MiB limit.",
        )
        .into());
    }
    let prefix = format!("data:{mime};base64,");
    Ok(String::from_utf8(base64(&bytes, &prefix)).map_err(|error| error.to_string())?)
}

fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("jpg")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Store a pasted screenshot next to the document and return its `assets/<name>` reference.
pub fn save_document_image(base_dir: &Path, bytes: &[u8]) -> Result<String> {
    if bytes.is_empty() || bytes.len() as u64 > ASSET_LIMIT {
        return Err(tr(
            "图片超过 10 MiB 上限。",
            "The image exceeds the 10 MiB limit.",
        )
        .into());
    }
    let extension = sniff_image(bytes).ok_or(tr(
        "仅支持粘贴 PNG、JPEG 或 WebP 图片。",
        "Only PNG, JPEG or WebP images can be pasted.",
    ))?;
    let base = dunce::canonicalize(base_dir)?;
    let directory = base.join("assets");
    // An `assets` junction or symlink planted in the document folder would silently redirect
    // every pasted image outside it, while cloud placeholders (OneDrive) must still work.
    if let Ok(metadata) = fs::symlink_metadata(&directory) {
        if crate::folders::is_disallowed_reparse_point_with_meta(&directory, &metadata)? {
            return Err(tr(
                "图片目录是链接，已拒绝写入。",
                "The image folder is a link; writing into it was refused.",
            )
            .into());
        }
    }
    fs::create_dir_all(&directory)?;
    let canonical_dir = dunce::canonicalize(&directory)?;
    if !crate::folders::is_within(&canonical_dir, &base) {
        return Err(tr(
            "图片目录不在文档所在文件夹内。",
            "The image folder is outside the document's folder.",
        )
        .into());
    }
    let mut random = [0u8; 4];
    getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default();
    let short: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let name = format!("img-{stamp}-{short}.{extension}");
    // create_new refuses to overwrite an existing asset, so retry with a fresh suffix.
    for attempt in 0..8u32 {
        let candidate = if attempt == 0 {
            name.clone()
        } else {
            format!("img-{stamp}-{short}{attempt}.{extension}")
        };
        let path = directory.join(&candidate);
        match File::options().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let written = file.write_all(bytes).and_then(|()| file.sync_all());
                drop(file);
                if let Err(error) = written {
                    let _ = fs::remove_file(&path);
                    return Err(error.into());
                }
                return Ok(format!("assets/{candidate}"));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(tr("无法保存图片。", "The image could not be saved.").into())
}

/* ------------------------------------------------------------- scratch assets */

/// Where a scratch document keeps the screenshots pasted before it had a file:
/// `<data_dir>/scratch-assets/<doc_id>`.
pub fn scratch_asset_dir(data_dir: &Path, doc_id: i64) -> PathBuf {
    data_dir.join("scratch-assets").join(doc_id.to_string())
}

fn prepare_scratch_dir(base: &Path) -> Result<()> {
    fs::create_dir_all(base)?;
    let metadata = fs::symlink_metadata(base)?;
    if crate::folders::is_disallowed_reparse_point_with_meta(base, &metadata)? {
        return Err(tr(
            "图片暂存目录是链接，已拒绝写入。",
            "The image scratch folder is a link; writing into it was refused.",
        )
        .into());
    }
    Ok(())
}

/// Store a pasted screenshot for a document that has no file on disk yet.
pub fn save_scratch_image(data_dir: &Path, doc_id: i64, bytes: &[u8]) -> Result<String> {
    let base = scratch_asset_dir(data_dir, doc_id);
    prepare_scratch_dir(&base)?;
    save_document_image(&base, bytes)
}

/// Read one scratch screenshot back; the same sandbox rules as a linked document apply.
pub fn read_scratch_asset(data_dir: &Path, doc_id: i64, relative: &str) -> Result<String> {
    read_document_asset(&scratch_asset_dir(data_dir, doc_id), relative)
}

/// Remove the scratch folder of a document, and its parent when it is left empty.
///
/// A junction or symlink squatting on that path is unlinked itself, never traversed, so the
/// cleanup can never delete anything outside the data directory.
pub fn remove_scratch_assets(data_dir: &Path, doc_id: i64) -> Result<()> {
    let base = scratch_asset_dir(data_dir, doc_id);
    let Ok(metadata) = fs::symlink_metadata(&base) else {
        return Ok(());
    };
    if crate::folders::is_disallowed_reparse_point_with_meta(&base, &metadata)? {
        let _ = fs::remove_dir(&base);
        return Ok(());
    }
    fs::remove_dir_all(&base)?;
    if let Some(parent) = base.parent() {
        // Only succeeds while the folder is empty, which is exactly the intent.
        let _ = fs::remove_dir(parent);
    }
    Ok(())
}

/// One plain image file name: no separators, no `..`, and a whitelisted extension.
pub fn is_asset_file_name(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return false;
    }
    let path = Path::new(name);
    let mut components = path.components();
    if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
        return false;
    }
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| asset_mime(extension).is_some())
}

pub(super) fn numbered_asset_name(name: &str, attempt: u32) -> String {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("image");
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("png");
    format!("{stem}-{attempt}.{extension}")
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decode `%XX` UTF-8 escapes so references like `fig%201.png` or `%E5%9B%BE.png` match disk
/// filenames even when Markdown writers percent-encode spaces or non-ASCII characters.
fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut index = 0;
    let mut pending = Vec::new();
    let flush = |pending: &mut Vec<u8>, out: &mut String| {
        if !pending.is_empty() {
            out.push_str(&String::from_utf8_lossy(pending));
            pending.clear();
        }
    };
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[index + 1]), hex_val(bytes[index + 2])) {
                pending.push((hi << 4) | lo);
                index += 3;
                continue;
            }
        }
        flush(&mut pending, &mut out);
        if let Some(ch) = input[index..].chars().next() {
            out.push(ch);
            index += ch.len_utf8();
        } else {
            break;
        }
    }
    flush(&mut pending, &mut out);
    out
}

/// Canonicalize `<dir>/assets` only when it is a real directory inside `dir`, never a symlink
/// or junction escaping the document folder.
fn verified_assets_dir(dir: &Path) -> Result<Option<PathBuf>> {
    let base = match dunce::canonicalize(dir) {
        Ok(base) => base,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let assets = base.join("assets");
    let metadata = match fs::symlink_metadata(&assets) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if crate::folders::is_disallowed_reparse_point_with_meta(&assets, &metadata)? {
        return Err(tr(
            "图片目录是链接，已拒绝访问。",
            "The image folder is a link; access was refused.",
        )
        .into());
    }
    if !metadata.is_dir() {
        return Ok(None);
    }
    let canonical = dunce::canonicalize(&assets)?;
    if !crate::folders::is_within(&canonical, &base) {
        return Err(tr(
            "图片目录不在文档所在文件夹内。",
            "The image folder is outside the document's folder.",
        )
        .into());
    }
    Ok(Some(canonical))
}

/// Every image in `<dir>/assets` that no Markdown body in `dir` mentions.
///
/// The test is deliberately conservative: a name that appears anywhere in any body (including
/// case-folded and percent-decoded forms) counts as referenced, so a shared stem (`img-1.png`
/// inside `img-10.png`) can only ever keep a file, never delete one that is still in use.
pub fn unused_assets(dir: &Path, bodies: &[String]) -> Result<Vec<String>> {
    let Some(assets) = verified_assets_dir(dir)? else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    for entry in fs::read_dir(&assets)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if crate::folders::is_disallowed_reparse_point_with_meta(&path, &metadata)?
            || !metadata.is_file()
        {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_asset_file_name(&name) {
            continue;
        }
        names.push(name);
    }
    names.sort();
    let mut referenced = std::collections::HashSet::new();
    for body in bodies {
        let mut remaining = body.as_str();
        while let Some(index) = remaining
            .as_bytes()
            .windows(b"assets/".len())
            .position(|window| window.eq_ignore_ascii_case(b"assets/"))
        {
            remaining = &remaining[index + "assets/".len()..];
            let length = remaining
                .char_indices()
                .find_map(|(index, ch)| {
                    (ch.is_whitespace() || matches!(ch, '\\' | '"' | ')' | ']' | '>' | '?' | '#'))
                        .then_some(index)
                })
                .unwrap_or(remaining.len());
            let candidate = &remaining[..length];
            if !candidate.is_empty() {
                referenced.insert(candidate.to_lowercase());
                referenced.insert(percent_decode_lossy(candidate).to_lowercase());
            }
            remaining = &remaining[length..];
        }
    }
    Ok(names
        .into_iter()
        .filter(|name| {
            let needle = name.to_lowercase();
            !referenced
                .iter()
                .any(|candidate| candidate.contains(&needle))
        })
        .collect())
}

/// Delete plain image names below `<dir>/assets`. Every name is validated before any unlink, so
/// a rejected name can never leave the folder half-cleaned.
pub fn delete_assets(dir: &Path, names: &[String]) -> Result<usize> {
    for name in names {
        if !is_asset_file_name(name) {
            return Err(tr("图片文件名无效。", "Invalid image file name.").into());
        }
    }
    let Some(assets) = verified_assets_dir(dir)? else {
        return Ok(0);
    };
    let mut removed = 0;
    for name in names {
        let path = assets.join(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if crate::folders::is_disallowed_reparse_point_with_meta(&path, &metadata)?
            || !metadata.is_file()
        {
            return Err(tr(
                "图片文件是链接，已拒绝删除。",
                "The image file is a link or not a regular file; deletion was refused.",
            )
            .into());
        }
        fs::remove_file(&path)?;
        removed += 1;
    }
    Ok(removed)
}

/// Rewrite `assets/<old>` references to `assets/<new>` in a single left-to-right pass so
/// colliding renames such as `(a.png -> a-2.png)` and `(a-2.png -> a-3.png)` never chain.
pub fn rewrite_asset_references(body: &str, renames: &[(String, String)]) -> Option<String> {
    if renames.is_empty() || !body.contains("assets/") {
        return None;
    }
    let mut replacements: Vec<(String, String)> = renames
        .iter()
        .map(|(old, new)| (format!("assets/{old}"), format!("assets/{new}")))
        .collect();
    replacements.sort_by_key(|left| std::cmp::Reverse(left.0.len()));

    let mut out = String::with_capacity(body.len());
    let mut cursor = 0;
    let mut changed = false;
    while let Some(rel) = body[cursor..].find("assets/") {
        let pos = cursor + rel;
        out.push_str(&body[cursor..pos]);
        if let Some((from, to)) = replacements
            .iter()
            .find(|(from, _)| body[pos..].starts_with(from.as_str()))
        {
            out.push_str(to);
            cursor = pos + from.len();
            changed = true;
        } else {
            out.push_str("assets/");
            cursor = pos + "assets/".len();
        }
    }
    if !changed {
        return None;
    }
    out.push_str(&body[cursor..]);
    Some(out)
}

/// Move the screenshots of a scratch document into `<target_dir>/assets` on first save.
///
/// Every copy is read back before its source is unlinked, a name already taken by different
/// bytes gets a numbered suffix (and is reported, so the caller can rewrite the references),
/// and an identical file already sitting there is simply adopted.
#[cfg(test)]
pub fn adopt_scratch_assets(
    data_dir: &Path,
    doc_id: i64,
    target_dir: &Path,
) -> Result<Vec<(String, String)>> {
    adopt_scratch_assets_inner(data_dir, doc_id, target_dir, true)
}

/// Copy scratch images beside a prospective first save without consuming the originals.
pub fn copy_scratch_assets(
    data_dir: &Path,
    doc_id: i64,
    target_dir: &Path,
) -> Result<Vec<(String, String)>> {
    adopt_scratch_assets_inner(data_dir, doc_id, target_dir, false)
}

fn adopt_scratch_assets_inner(
    data_dir: &Path,
    doc_id: i64,
    target_dir: &Path,
    remove_source: bool,
) -> Result<Vec<(String, String)>> {
    let source = scratch_asset_dir(data_dir, doc_id).join("assets");
    if !source.is_dir() {
        if remove_source {
            remove_scratch_assets(data_dir, doc_id)?;
        }
        return Ok(Vec::new());
    }
    let target = dunce::canonicalize(target_dir)?;
    let destination = target.join("assets");
    if let Ok(metadata) = fs::symlink_metadata(&destination) {
        if crate::folders::is_disallowed_reparse_point_with_meta(&destination, &metadata)? {
            return Err(tr(
                "目标图片目录是链接，已拒绝写入。",
                "The target image folder is a link; the move was refused.",
            )
            .into());
        }
    }
    fs::create_dir_all(&destination)?;
    let canonical_dest = dunce::canonicalize(&destination)?;
    if !crate::folders::is_within(&canonical_dest, &target) {
        return Err(tr(
            "目标图片目录不在文档所在文件夹内。",
            "The target image folder is outside the document's folder.",
        )
        .into());
    }
    let mut renames = Vec::new();
    for entry in fs::read_dir(&source)? {
        let entry = entry?;
        let source_path = entry.path();
        let entry_meta = fs::symlink_metadata(&source_path)?;
        if crate::folders::is_disallowed_reparse_point_with_meta(&source_path, &entry_meta)?
            || !entry_meta.is_file()
        {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_asset_file_name(&name) {
            continue;
        }
        if entry_meta.len() > MAX_DOCUMENT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The document asset exceeds the 20 MiB size limit",
            )
            .into());
        }
        let bytes = read_bounded(&mut File::open(&source_path)?)?;
        let mut attempt = 1u32;
        let mut candidate_name = name.clone();
        let mut renamed_to = None;
        loop {
            let candidate = canonical_dest.join(&candidate_name);
            if let Ok(metadata) = fs::symlink_metadata(&candidate) {
                if crate::folders::is_disallowed_reparse_point_with_meta(&candidate, &metadata)? {
                    return Err(tr(
                        "目标图片文件是链接，已拒绝写入。",
                        "The target image file is a link; writing was refused.",
                    )
                    .into());
                }
                if metadata.is_file()
                    && fs::read(&candidate).is_ok_and(|existing| existing == bytes)
                {
                    // Reuse the same image. A previous attempt may have chosen a numbered name.
                    if candidate_name != name {
                        renamed_to = Some(candidate_name.clone());
                    }
                    break;
                }
            } else {
                match File::options()
                    .write(true)
                    .create_new(true)
                    .open(&candidate)
                {
                    Ok(mut file) => {
                        let written = file.write_all(&bytes).and_then(|()| file.sync_all());
                        drop(file);
                        if let Err(error) = written {
                            let _ = fs::remove_file(&candidate);
                            return Err(error.into());
                        }
                        if fs::read(&candidate)? != bytes {
                            let _ = fs::remove_file(&candidate);
                            return Err(tr(
                                "迁入图片校验失败，已保留暂存副本。",
                                "The copied image failed verification; the scratch copy was kept.",
                            )
                            .into());
                        }
                        if candidate_name != name {
                            renamed_to = Some(candidate_name);
                        }
                        break;
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error.into()),
                }
            }
            attempt = attempt.saturating_add(1);
            if attempt > 32 {
                return Err(tr(
                    "目标图片目录中同名文件过多。",
                    "Too many files with that name in the target image folder.",
                )
                .into());
            }
            candidate_name = numbered_asset_name(&name, attempt);
        }
        if remove_source {
            fs::remove_file(&source_path)?;
        }
        if let Some(chosen) = renamed_to {
            renames.push((name, chosen));
        }
    }
    if remove_source {
        remove_scratch_assets(data_dir, doc_id)?;
    }
    Ok(renames)
}
