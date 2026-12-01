//! 存量图片按当前档位重压：后台一条线程，可取消，退出程序不会留念想。
//!
//! 为什么单独一个任务而不是「切换档位时顺手做」：一张 14MP 的 PNG 解码 + 编码
//! 要一百多毫秒、峰值内存上百 MB，切开关那一刻同步做会把界面卡住。
//!
//! 判据只看 `asset.repack_tier`：它记着这张图上次按哪个档位评估过。切档位后
//! 这个值不等于当前档位，才会被重新排队——所以切回无损档也不会把已经压坏的
//! 图再「无损」一遍（已经丢了的信息回不来，已是有损档的结果就留着）。
//!
//! 单张图失败就跳过往后走，原图不动；整体可中断，关掉程序后下次再点「重压」
//! 会从还没评估过的那些继续。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::storage::compress::{self, Tier};

/// 任务进度快照（设置页每帧读一次）。
#[derive(Clone, Debug, Default)]
pub struct Progress {
    /// 还在跑。
    pub running: bool,
    /// 本轮要处理的张数（启动时定下）。
    pub total: usize,
    /// 已处理张数。
    pub done: usize,
    /// 失败张数。
    pub failed: usize,
    /// 省下的字节数。
    pub saved: u64,
    /// 用户中途取消。
    pub cancelled: bool,
}

/// 内部状态：进度 + 取消旗。
struct Job {
    progress: Progress,
    cancel: AtomicBool,
}

/// 全局任务状态（进程内只有一个重压任务）。
fn job() -> &'static Mutex<Job> {
    static JOB: OnceLock<Mutex<Job>> = OnceLock::new();
    JOB.get_or_init(|| {
        Mutex::new(Job {
            progress: Progress::default(),
            cancel: AtomicBool::new(false),
        })
    })
}

/// 读一次进度快照。
pub fn progress() -> Progress {
    job().lock().map(|job| job.progress.clone()).unwrap_or_default()
}

/// 请求取消（正在编的那张会跑完，之后收手）。
pub fn cancel() {
    if let Ok(job) = job().lock() {
        job.cancel.store(true, Ordering::Relaxed);
    }
}

/// 起一轮重压；已经在跑就返回 `false`（不排队、不叠加）。
pub fn start() -> bool {
    let tier = crate::storage::image_compress();
    let Ok(mut guard) = job().lock() else {
        return false;
    };
    if guard.progress.running {
        return false;
    }
    guard.cancel.store(false, Ordering::Relaxed);
    guard.progress = Progress {
        running: true,
        ..Progress::default()
    };
    drop(guard);
    let spawned = std::thread::Builder::new()
        .name("clipline-repack".to_string())
        .spawn(move || run(tier))
        .is_ok();
    if !spawned {
        if let Ok(mut guard) = job().lock() {
            guard.progress.running = false;
        }
    }
    spawned
}

/// 主体：逐张读盘 → 解码 → 编码 → 写新文件 → 改行 → 删旧文件。
fn run(tier: Tier) {
    let root = crate::storage::data_dir();
    let rows = crate::storage::db::with(|db| db.assets_to_repack(tier.key())).unwrap_or_default();
    if let Ok(mut guard) = job().lock() {
        guard.progress.total = rows.len();
    }
    for row in rows {
        // 每张之间看一眼取消旗：正在编的那张不打断，避免半截文件。
        let cancel = job()
            .lock()
            .map(|guard| guard.cancel.load(Ordering::Relaxed))
            .unwrap_or(true);
        if cancel {
            break;
        }
        let outcome = repack_one(&root, &row, tier);
        if let Ok(mut guard) = job().lock() {
            guard.progress.done += 1;
            match outcome {
                Ok(saved) => guard.progress.saved += saved,
                Err(()) => guard.progress.failed += 1,
            }
        }
    }
    // 文件被换过路径了：把界面内存里的路径重解一遍，否则卡片会指向旧文件。
    crate::clipboard::refresh_asset_paths();
    if let Ok(mut guard) = job().lock() {
        guard.progress.running = false;
        guard.progress.cancelled = guard.cancel.load(Ordering::Relaxed);
    }
}

/// 处理一张；返回省下的字节数。
fn repack_one(
    root: &std::path::Path,
    row: &crate::storage::db::asset::RepackRow,
    tier: Tier,
) -> Result<u64, ()> {
    let absolute = root.join(row.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    let Ok(bytes) = std::fs::read(&absolute) else {
        eprintln!("重压跳过：读文件失败 {}", row.rel_path);
        // 文件没了：标记过，别再每轮重扫。
        crate::storage::db::with(|db| {
            db.mark_repack_skipped(&row.uid, tier.key());
            Some(())
        });
        return Err(());
    };
    // 表里的尺寸已能判定超限：先筛一道，不为 40MP 大图白解码一次。
    if row.width as u64 * row.height as u64 > compress::MAX_PIXELS {
        crate::storage::db::with(|db| {
            db.mark_repack_skipped(&row.uid, tier.key());
            Some(())
        });
        return Ok(0);
    }
    // 解码一次拿像素；尺寸以文件为准，表里的尺寸只作参考。
    let Some((rgba, width, height, sixteen_bit)) = compress::decode(&bytes) else {
        eprintln!("重压跳过：解码失败 {}", row.rel_path);
        crate::storage::db::with(|db| {
            db.mark_repack_skipped(&row.uid, tier.key());
            Some(())
        });
        return Err(());
    };
    let animated = row.ext == "gif" && compress::gif_is_animated(&bytes);
    let ext: &'static str = match row.ext.as_str() {
        "png" => "png",
        "bmp" => "bmp",
        "gif" => "gif",
        "jpg" => "jpg",
        "jpeg" => "jpeg",
        "jfif" => "jfif",
        "webp" => "webp",
        _ => {
            eprintln!("重压跳过：不认的扩展名 {}", row.rel_path);
            crate::storage::db::with(|db| {
                db.mark_repack_skipped(&row.uid, tier.key());
                Some(())
            });
            return Err(());
        }
    };
    let Some(out) = compress::compress(&rgba, width, height, ext, &bytes, tier, sixteen_bit, animated)
    else {
        // 不用压（或压不小）：记一笔，换档位前不再来。
        crate::storage::db::with(|db| {
            db.mark_repack_skipped(&row.uid, tier.key());
            Some(())
        });
        return Ok(0);
    };
    let saved = bytes.len().saturating_sub(out.bytes.len()) as u64;
    let replaced = crate::storage::db::with(|db| {
        db.replace_asset_bytes(
            root,
            &row.uid,
            &out.bytes,
            out.ext,
            out.codec.key(),
            bytes.len() as u64,
            &row.ext,
            tier.key(),
        )
    })
    .flatten();
    match replaced {
        Some(_) => Ok(saved),
        None => {
            // 改库失败：新文件没人用才清掉。重编码结果与原件一模一样时（同一份 sha）
            // 新文件就是旧文件本身，删了会让卡片指空。
            eprintln!("重压后改库失败：{}（原指纹 {}）", row.uid, &row.sha256);
            let sha = crate::storage::db::asset::sha256_hex(&out.bytes);
            let in_use = crate::storage::db::with(|db| db.blob_in_use(&sha)).unwrap_or(true);
            if !in_use {
                let orphan = root.join(format!("data/images/{}/{}.{}", &sha[..2], sha, out.ext));
                let _ = std::fs::remove_file(orphan);
            }
            Err(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 没任务时进度全是零、不是 running。
    #[test]
    fn idle_progress_is_empty() {
        let progress = progress();
        assert!(!progress.running);
        assert_eq!(progress.total, 0);
        assert_eq!(progress.done, 0);
    }

    /// 档位与压缩态键转换（坏值回落到默认，不 panic）。
    #[test]
    fn keys_fall_back() {
        assert_eq!(Tier::from_key("乱写"), Tier::Lossless);
        assert_eq!(compress::Codec::from_key("乱写"), compress::Codec::Kept);
        assert_eq!(compress::Codec::from_key("lossy"), compress::Codec::Lossy);
    }

    /// 整条链路：造一张 PNG 进库 → 跑任务 → 变成 WebP、像素不变、旧文件没了。
    #[test]
    fn repacks_png_to_webp_and_keeps_pixels() {
        // 数据目录进程内只解析一次：别的用例抢先就用它那份，断言照样按它来。
        if std::env::var_os("CLIPLINE_DATA_DIR").is_none() {
            let dir = std::env::temp_dir().join(format!("clipline-repack-{}", std::process::id()));
            assert!(std::fs::create_dir_all(&dir).is_ok());
            unsafe { std::env::set_var("CLIPLINE_DATA_DIR", &dir) };
        }
        crate::storage::set_image_compress_for_test(Tier::Lossless);
        let root = crate::storage::data_dir();
        // 有噪点的图才压得动（纯色会被压成几十字节，看不出链路）。
        let (width, height) = (120u32, 90u32);
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for index in 0..(width * height) {
            let value = (index * 37 % 251) as u8;
            rgba.extend_from_slice(&[value, value.wrapping_mul(3), value.wrapping_add(11), 255]);
        }
        let png = compress::encode_png(&rgba, width, height).unwrap();
        let asset = crate::storage::db::with(|db| {
            db.store_asset(
                &root,
                crate::storage::db::asset::NewAsset {
                    kind: crate::storage::db::asset::AssetKind::Image,
                    bucket: "data/images",
                    bytes: &png,
                    width,
                    height,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
        })
        .flatten()
        .expect("入队应能登记");
        let old_file = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        assert!(old_file.exists());

        assert!(start(), "任务应能起来");
        // 图很小，几轮 250ms 足够；最多等 8 秒。
        for _ in 0..32 {
            if !progress().running {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        assert!(!progress().running, "任务应已结束");
        assert_eq!(progress().failed, 0, "不该有失败");
        assert!(progress().saved > 0, "应该省下字节");
        let rel = crate::storage::db::with(|db| db.asset_paths().get(&asset.uid).cloned())
            .flatten()
            .expect("改完仍在表里");
        assert!(rel.ends_with(".webp"), "落点应是 WebP：{rel}");
        let new_file = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let back = image::open(&new_file).expect("新文件应能解码").to_rgba8();
        assert_eq!(back.as_raw(), &rgba, "无损档必须逐点相同");
        assert!(!old_file.exists(), "旧 PNG 应被删掉");
    }
}
