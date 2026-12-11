use std::path::{Path, PathBuf};

use clip_store::db::asset::AssetKind;
use clip_store::settings::Settings;

use super::Report;
use super::map::{OldClip, OldData, OldSettings};

/// 读取旧配置；文件不存在或损坏时返回 None。
pub(super) fn read_old_settings(root: &Path) -> Option<OldSettings> {
    let text = std::fs::read_to_string(root.join("settings.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// 读取旧数据；文件不存在或损坏时返回空数据。
pub(super) fn read_old_data(data_dir: &Path) -> OldData {
    read_old_data_file(&data_dir.join("data.json"))
}

/// 读取指定的 `data.json`（用户在提示窗里自己选的那份也走这里）。
///
/// 顶层键是 `clips`，不是 `items`；旧版每条的 id 是「毫秒-随机数」字符串，
/// 所以要解成 `OldData` 这份形状，不能直接解成 `ClipItem`。
pub(super) fn read_old_data_file(file: &Path) -> OldData {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str::<OldData>(&text).ok())
        .unwrap_or_default()
}

/// 读取新目录的 settings.json。
pub(super) fn read_settings(root: &Path) -> Option<Settings> {
    let text = std::fs::read_to_string(root.join("settings.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// 从临时目录的库读回卡片（只给单测用）。
#[cfg(test)]
pub(super) fn read_items(root: &Path) -> Vec<clip_core::model::ClipItem> {
    let Ok(db) = clip_store::db::Db::open_at(&root.join("clipline.sqlite3")) else {
        return Vec::new();
    };
    db.load_items_in(root)
}

/// 写入指定目录的 settings.json。
pub(super) fn write_settings(root: &Path, settings: &Settings) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|err| format!("创建数据目录失败：{err}"))?;
    let text =
        serde_json::to_string_pretty(settings).map_err(|err| format!("序列化设置失败：{err}"))?;
    std::fs::write(root.join("settings.json"), text).map_err(|err| format!("写入设置失败：{err}"))
}

/// 目录里是否有任何文件。
pub(super) fn has_files(directory: &Path) -> bool {
    directory
        .read_dir()
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

/// 目录里的文件数量（不递归）。
pub(super) fn count_files(directory: &Path) -> usize {
    directory
        .read_dir()
        .map(|entries| entries.filter_map(|entry| entry.ok()).count())
        .unwrap_or(0)
}

/// 把旧图片复制/解码到新 images 目录，返回新路径。
pub(super) fn import_image(
    db: &mut clip_store::db::Db,
    clip: &OldClip,
    old_data_dir: &Path,
    new_root: &Path,
    _id: u64,
    report: &mut Report,
) -> Option<(PathBuf, String)> {
    // 候选顺序：path 字段 → images/<旧 id>.png → thumb 里的 base64。
    let mut sources: Vec<PathBuf> = Vec::new();
    if let Some(path) = clip.path.as_deref() {
        let path = PathBuf::from(path);
        sources.push(if path.is_absolute() {
            path
        } else {
            old_data_dir.join(path)
        });
    }
    sources.push(old_data_dir.join("images").join(format!("{}.png", clip.id)));
    let root = new_root;
    for source in sources {
        if !source.is_file() {
            continue;
        }
        if let Some(registered) = import_asset_file(db, &root, &source) {
            report.images_copied += 1;
            return Some(registered);
        }
    }
    if let Some(bytes) = clip.thumb.as_deref().and_then(decode_data_uri) {
        let (width, height) = image::load_from_memory(&bytes)
            .map(|image| (image.width(), image.height()))
            .unwrap_or((0, 0));
        if let Some(asset) = clip_store::db::with(|db| {
            db.store_asset(
                &root,
                clip_store::db::asset::NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes: &bytes,
                    width,
                    height,
                    ext: "png",
                    // 迁移不在这里解码，档位留空：交给后台重压任务按当前档位处理。
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
        })
        .flatten()
        {
            report.images_copied += 1;
            let path = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
            return Some((path, asset.uid));
        }
    }
    None
}

/// 读文件 → 按内容指纹登记成资源，返回 (新绝对路径, uid)。
fn import_asset_file(
    db: &mut clip_store::db::Db,
    root: &Path,
    source: &Path,
) -> Option<(PathBuf, String)> {
    let bytes = std::fs::read(source).ok()?;
    let (width, height) = image::image_dimensions(source).unwrap_or((0, 0));
    let asset = db.store_asset(
        root,
        clip_store::db::asset::NewAsset {
            kind: AssetKind::Image,
            bucket: "data/images",
            bytes: &bytes,
            width,
            height,
            ext: "png",
            codec: "kept",
            orig_bytes: 0,
            orig_ext: "",
            tier: "",
        },
    )?;
    let path = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    Some((path, asset.uid))
}

/// 解码 data:image/png;base64,… 形式的缩略图。
fn decode_data_uri(thumb: &str) -> Option<Vec<u8>> {
    let payload = thumb.split_once("base64,")?.1;
    decode_base64(payload)
}

/// 极简 base64 解码（只处理标准字母表与 '=' 填充，不引入额外依赖）。
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    let mut output = Vec::with_capacity(text.len() * 3 / 4);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        } as u32;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(output)
}

#[cfg(test)]
/// 创建独立的临时目录，避免测试互相影响。
pub(super) fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("clipline-migrate-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::decode_data_uri;

    /// base64 解码：容错换行与填充。
    #[test]
    fn decodes_base64_thumb() {
        let bytes = decode_data_uri("data:image/png;base64,iVBORw0KGgo=").unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    }
}
