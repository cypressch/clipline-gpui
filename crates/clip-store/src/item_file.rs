//! 文件卡与图片卡共用的有效性判定。

/// 图片卡落盘的文件还能不能当缩略图用：存在、非空、PNG 头正确。
fn image_file_ok(path: &std::path::Path) -> bool {
    use std::io::Read;
    // 只看文件头 12 字节，不解码：这个判定每帧都会调一遍。
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 12];
    let Ok(read) = file.read(&mut head) else {
        return false;
    };
    looks_like_image(&head[..read])
}

/// 文件头是不是认得出来的图片（入库压缩后的图往往是 WebP，不能再只认 PNG）。
///
/// 零字节文件也走这里：`read` 拿到 0 字节，依然算失效。
fn looks_like_image(head: &[u8]) -> bool {
    head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(&[0xFF, 0xD8, 0xFF])
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || head.starts_with(b"BM")
        // RIFF....WEBP：容器头里第 8..12 字节才是格式标识。
        || (head.len() >= 12 && head.starts_with(b"RIFF") && &head[8..12] == b"WEBP")
}

/// 卡片是否失效：文件卡源文件全没了；图片卡文件缺失、为空或不是认得的图片（缩略图缺失也算）。
pub fn item_file_invalid(item: &clip_core::model::ClipItem) -> bool {
    match item.kind {
        clip_core::model::Kind::File => {
            !item.files.is_empty() && item.files.iter().all(|path| !path.exists())
        }
        clip_core::model::Kind::Image => item
            .image_path
            .as_ref()
            .map(|path| !image_file_ok(path))
            .unwrap_or(true),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_every_format_we_store() {
        assert!(looks_like_image(b"\x89PNG\r\n\x1a\n...."));
        assert!(looks_like_image(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0]));
        assert!(looks_like_image(b"GIF89a...."));
        assert!(looks_like_image(b"GIF87a...."));
        assert!(looks_like_image(b"BM...."));
        assert!(looks_like_image(b"RIFF\x26\0\0\0WEBPVP8L"));
        // 零字节、认不出来的是失效。
        assert!(!looks_like_image(b""));
        assert!(!looks_like_image(b"RIFFxxxxWAVE"));
        assert!(!looks_like_image(b"hello world!"));
    }
}
