use super::tree::{Directory, identity, visit_names};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, io::{self, Read}, os::windows::fs::MetadataExt, path::Path};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

pub const MAX_ENTRIES: usize = 2_000;
pub const MAX_DEPTH: usize = 32;
pub const MAX_BYTES: u64 = 16 * 1024 * 1024 * 1024;
pub const MAX_ENCODED: usize = 3_000_000;
/// 单文件图片清单的虚拟路径前缀，不对应清单中的目录条目。
pub const IMAGE_TAG: &str = "@image/";

fn invalid(reason: &str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, reason) }

pub fn validate_relative(path: &str) -> io::Result<()> {
    if path.len() > 1024 || path.split('/').count() > MAX_DEPTH {
        return Err(invalid("相对路径超出上限"));
    }
    for part in path.split('/') {
        let stem = part.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
            || ["COM", "LPT"].iter().any(|prefix| stem.strip_prefix(prefix)
                .is_some_and(|n| matches!(n, "0"|"1"|"2"|"3"|"4"|"5"|"6"|"7"|"8"|"9"|"¹"|"²"|"³")));
        if part.is_empty() || part.ends_with([' ', '.']) || device || part.encode_utf16().count() > 255
            || part.chars().any(|c| c.is_control() || matches!(c, '\\' | ':' | '"' | '<' | '>' | '|' | '?' | '*')) {
            return Err(invalid("相对路径包含非法 Windows 段"));
        }
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub entry_idx: usize,
    pub relative_path: String,
    pub entry_kind: String,
    pub bytes: u64,
    pub sha256: Option<String>,
    #[serde(skip, default)]
    pub source_identity: [u8; 24],
}

pub struct Manifest {
    pub entries: Vec<Entry>,
    pub total_bytes: u64,
    pub skipped: usize,
}

pub fn image_name(entries: &[Entry]) -> Option<&str> {
    let [entry] = entries else { return None; };
    if entry.entry_kind != "file" { return None; }
    entry.relative_path.strip_prefix(IMAGE_TAG)
        .filter(|name| !name.is_empty() && !name.contains('/'))
}

/// 编码上限应用于实际字节，后续协议封装也须在最终编码时复用此校验。
pub fn validate_manifest(entries: &[Entry], encoded_len: usize) -> io::Result<u64> {
    if entries.len() > MAX_ENTRIES || encoded_len > MAX_ENCODED { return Err(invalid("清单超出上限")); }
    let mut names = HashMap::new();
    let mut total = 0_u64;
    for (idx, entry) in entries.iter().enumerate() {
        validate_relative(&entry.relative_path)?;
        let dir = match (entry.entry_kind.as_str(), entry.sha256.as_deref(), entry.bytes) {
            ("dir", None, 0) => true,
            ("file", Some(sha), _) if sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()) => false,
            _ => return Err(invalid("清单条目类型或摘要无效")),
        };
        if entry.entry_idx != idx || names.insert(entry.relative_path.to_uppercase(), (&entry.relative_path, dir)).is_some() {
            return Err(invalid("清单索引或路径重复"));
        }
        total = total.checked_add(entry.bytes).filter(|&n| n <= MAX_BYTES)
            .ok_or_else(|| invalid("文件总量超出上限"))?;
    }
    if image_name(entries).is_none() {
        for entry in entries {
            if let Some((parent, _)) = entry.relative_path.rsplit_once('/')
                && !names.get(&parent.to_uppercase()).is_some_and(|(name, dir)| *dir && name.as_str()==parent) {
                return Err(invalid("缺少同名父目录或存在文件前缀冲突"));
            }
        }
    }
    Ok(total)
}

pub fn enumerate(paths: &[impl AsRef<Path>]) -> io::Result<Manifest> {
    let mut result = Manifest { entries: Vec::new(), total_bytes: 0, skipped: 0 };
    for path in paths {
        let path = path.as_ref();
        let parent = Directory::open(path.parent().ok_or_else(|| invalid("缺少源父目录"))?)?;
        let name = path.file_name().and_then(|s| s.to_str()).ok_or_else(|| invalid("源名称不是 UTF-8"))?;
        visit(&parent, name, name.to_owned(), &mut result)?;
    }
    result.entries.sort_unstable_by(|a,b| a.relative_path.cmp(&b.relative_path));
    for (idx, entry) in result.entries.iter_mut().enumerate() { entry.entry_idx = idx; }
    let encoded = serde_json::to_vec(&result.entries).map_err(io::Error::other)?;
    validate_manifest(&result.entries, encoded.len())?;
    Ok(result)
}

fn visit(parent: &Directory, name: &str, relative: String, out: &mut Manifest) -> io::Result<()> {
    let mut file = parent.read_entry(name)?;
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 { out.skipped += 1; return Ok(()); }
    validate_relative(&relative)?;
    if out.entries.len() >= MAX_ENTRIES { return Err(invalid("条目超出上限")); }
    let id = identity(&file)?;
    let (kind, bytes, sha256) = if meta.is_dir() { ("dir", 0, None) } else if meta.is_file() {
        out.total_bytes = out.total_bytes.checked_add(meta.len()).filter(|&n| n <= MAX_BYTES)
            .ok_or_else(|| invalid("文件总量超出上限"))?;
        let mut sha = Sha256::new();
        let read = io::copy(&mut (&mut file).take(meta.len() + 1), &mut sha)?;
        let after = file.metadata()?;
        if read != meta.len() || read != after.len() || meta.last_write_time() != after.last_write_time() {
            return Err(invalid("枚举期间源文件发生变化"));
        }
        ("file", read, Some(format!("{:x}", sha.finalize())))
    } else { return Err(invalid("只支持普通文件和目录")); };
    out.entries.push(Entry {entry_idx: 0, relative_path: relative.clone(), entry_kind: kind.into(), bytes, sha256, source_identity:id});
    if meta.is_dir() {
        let directory = parent.open_directory(name)?;
        visit_names(&file, |child, attrs| {
            if attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 { out.skipped += 1; return Ok(()); }
            let name = child.into_string().map_err(|_| invalid("源名称不是 UTF-8"))?;
            visit(&directory, &name, format!("{relative}/{name}"), out)
        })?;
    }
    Ok(())
}
