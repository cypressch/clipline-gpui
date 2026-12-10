//! 资源登记、重压与清理的回归测试。

use super::*;

/// 临时目录：每个用例一个，跑完自己删。
fn temp_root(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("clipline-asset-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 同样的字节登记两次：只落一个文件、一条记录，引用计数变 2。
#[test]
fn same_bytes_share_one_asset() {
    let root = temp_root("same");
    let db_path = root.join("t.sqlite3");
    let mut db = Db::open_at(&db_path).unwrap();
    let bytes = b"\x89PNG\r\n\x1a\nfake-png-payload";
    let first = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: bytes,
                width: 10,
                height: 20,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .expect("首次登记");
    let second = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: bytes,
                width: 10,
                height: 20,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .expect("再次登记");
    assert_eq!(first.uid, second.uid, "同内容必须复用同一条记录");
    assert_eq!(first.rel_path, second.rel_path);
    assert_eq!(db.asset_ref_count(&first.uid), 0, "登记本身不计引用");
    let absolute = root.join(first.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    assert!(absolute.exists(), "文件应真的落盘：{}", absolute.display());
    // 桶目录名 = 指纹前两位。
    assert!(
        first
            .rel_path
            .contains(&format!("/{}/", &first.sha256[..2])),
        "应按指纹前两位分桶：{}",
        first.rel_path
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// 缩略图：宽超过 300 就等比缩小、文件名带宽度；已经更小的原样保留。
#[test]
fn thumbnail_scales_down_to_limit() {
    let root = temp_root("thumb");
    let db_path = root.join("t.sqlite3");
    let mut db = Db::open_at(&db_path).unwrap();
    // 造一张 800×600 的 PNG 当原图
    let image = image::RgbaImage::from_fn(800, 600, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let original = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: &png.into_inner(),
                width: 800,
                height: 600,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .unwrap();
    let (thumb_uid, thumb_rel) =
        make_thumbnail(&mut db, &root, &original.uid).expect("应能出缩略图");
    assert!(
        thumb_rel.contains("data/images/thumb/"),
        "落点：{thumb_rel}"
    );
    assert!(thumb_rel.ends_with(".png"), "是 PNG：{thumb_rel}");
    let file = root.join(thumb_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let scaled = image::image_dimensions(&file).unwrap();
    assert_eq!(scaled, (300, 225), "800×600 等比缩到 300 宽");
    assert_eq!(db.asset_ref_count(&thumb_uid), 0, "生成缩略图本身不算引用");
    let _ = std::fs::remove_dir_all(&root);
}

/// 引用计数减到 0 后不会变负数。
#[test]
fn ref_count_never_negative() {
    let root = temp_root("refs");
    let db_path = root.join("t.sqlite3");
    let mut db = Db::open_at(&db_path).unwrap();
    let asset = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Icon,
                bucket: "data/icons",
                bytes: b"icon-bytes",
                width: 32,
                height: 32,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .unwrap();
    db.bump_asset(&asset.uid, -1);
    db.bump_asset(&asset.uid, -1);
    assert_eq!(db.asset_ref_count(&asset.uid), 0);
    let _ = std::fs::remove_dir_all(&root);
}

/// 不同内容拿到不同 uid 与不同文件名。
#[test]
fn different_bytes_get_different_assets() {
    let root = temp_root("diff");
    let db_path = root.join("t.sqlite3");
    let mut db = Db::open_at(&db_path).unwrap();
    let a = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: b"aaaa",
                width: 1,
                height: 1,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .unwrap();
    let b = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: b"bbbb",
                width: 1,
                height: 1,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .unwrap();
    assert_ne!(a.uid, b.uid);
    assert_ne!(a.rel_path, b.rel_path);
    let _ = std::fs::remove_dir_all(&root);
}
/// 重压换字节：新文件落盘、行改成新路径、旧文件没人用就删掉。
#[test]
fn replace_asset_bytes_swaps_path_and_drops_old_file() {
    let root = temp_root("repack");
    let db_path = root.join("t.sqlite3");
    let mut db = Db::open_at(&db_path).unwrap();
    let old = b"old-png-bytes";
    let asset = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: old,
                width: 4,
                height: 4,
                ext: "png",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .unwrap();
    let old_file = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    assert!(old_file.exists());
    let new = b"new-webp-bytes";
    let removed = db
        .replace_asset_bytes(
            &root,
            &asset.uid,
            new,
            "webp",
            "lossless",
            old.len() as u64,
            "png",
            "lossless",
        )
        .expect("替换应成功");
    assert_eq!(removed, asset.rel_path);
    assert!(!old_file.exists(), "旧文件应被删掉");
    let (rel, codec, ext, orig): (String, String, String, i64) = db
        .conn
        .query_row(
            "SELECT rel_path, codec, orig_ext, orig_bytes FROM asset WHERE uid = ?1",
            [&asset.uid],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert!(rel.ends_with(".webp"), "落点：{rel}");
    assert_eq!(codec, "lossless");
    assert_eq!(orig, old.len() as i64);
    assert!(ext == "png");
    let new_file = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    assert!(new_file.exists(), "新文件应在");
    let _ = std::fs::remove_dir_all(&root);
}

/// 两张卡片共用同一份文件时，换其中一张不能把另一张还在用的文件删掉。
#[test]
fn replace_keeps_file_other_rows_still_use() {
    let root = temp_root("repack-shared");
    let db_path = root.join("t.sqlite3");
    let mut db = Db::open_at(&db_path).unwrap();
    let bytes = b"shared-bytes";
    let mut uids = Vec::new();
    // 同内容同种类同宽会复用同一条记录：换个宽度才能拿到两条指向同一份文件的记录。
    for width in [4u32, 5] {
        let asset = db
            .store_asset(
                &root,
                NewAsset {
                    kind: AssetKind::Image,
                    bucket: "data/images",
                    bytes,
                    width,
                    height: 6,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .unwrap();
        uids.push(asset);
    }
    let first = &uids[0];
    let file = root.join(first.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    assert!(file.exists());
    db.replace_asset_bytes(
        &root,
        &first.uid,
        b"recompressed",
        "webp",
        "lossless",
        12,
        "png",
        "lossless",
    )
    .expect("替换应成功");
    assert!(file.exists(), "另一条记录还在用这份文件，不能删");
    let _ = std::fs::remove_dir_all(&root);
}

/// 按档位挑待重压的图：评估过的跳过，换了档位才再进来。
#[test]
fn assets_to_repack_respects_tier() {
    let root = temp_root("repack-list");
    let db_path = root.join("t.sqlite3");
    let mut db = Db::open_at(&db_path).unwrap();
    db.store_asset(
        &root,
        NewAsset {
            kind: AssetKind::Image,
            bucket: "data/images",
            bytes: b"bigger-image-bytes",
            width: 10,
            height: 10,
            ext: "png",
            codec: "kept",
            orig_bytes: 0,
            orig_ext: "",
            tier: "lossless",
        },
    )
    .unwrap();
    assert!(
        db.assets_to_repack("lossless").is_empty(),
        "同档位已评估过，不再排队"
    );
    assert_eq!(db.assets_to_repack("high").len(), 1, "换档位要重新排队");
    let rows = db.assets_to_repack("high");
    assert_eq!(rows[0].ext, "png", "扩展名从 rel_path 里读");
    assert_eq!((rows[0].width, rows[0].height), (10, 10));
    // 标过之后同档位也不再来。
    db.mark_repack_skipped(&rows[0].uid, "high");
    assert!(db.assets_to_repack("high").is_empty());
    let _ = std::fs::remove_dir_all(&root);
}
/// 老库（没有压缩四列）打开时自动补列，已有行的 codec 落默认 kept、repack_tier 为空。
#[test]
fn opens_old_db_and_adds_compress_columns() {
    let root = temp_root("upgrade-compress");
    let db_path = root.join("t.sqlite3");
    {
        let mut db = Db::open_at(&db_path).unwrap();
        db.store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: b"old-row",
                width: 3,
                height: 3,
                ext: "png",
                codec: "lossless",
                orig_bytes: 8,
                orig_ext: "png",
                tier: "lossless",
            },
        )
        .unwrap();
        // 模拟上一版库：关掉应用连接（同步触发器随连接卸载），再用旧库夹具删列。
        drop(db);
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("DROP INDEX IF EXISTS idx_asset_repack;")
            .unwrap();
        for column in ["codec", "orig_bytes", "orig_ext", "repack_tier"] {
            conn.execute_batch(&format!("ALTER TABLE asset DROP COLUMN {column};"))
                .unwrap();
        }
    }
    let db = Db::open_at(&db_path).expect("老库应能打开");
    let (codec, orig, tier): (String, i64, String) = db
        .conn
        .query_row(
            "SELECT codec, orig_bytes, repack_tier FROM asset",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(codec, "kept", "老行按原字节算");
    assert_eq!(orig, 0);
    assert_eq!(tier, "", "空档位 = 还没评估过");
    assert_eq!(db.assets_to_repack("lossless").len(), 1, "会被重压任务捡到");
    let _ = std::fs::remove_dir_all(&root);
}
/// 同一份字节再「换」一次（q90 重编码结果与原件一模一样）不能把文件删掉。
#[test]
fn replace_with_identical_bytes_keeps_file() {
    let root = temp_root("repack-identical");
    let db_path = root.join("t.sqlite3");
    let mut db = Db::open_at(&db_path).unwrap();
    let bytes = b"identical-webp-bytes";
    let asset = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes,
                width: 4,
                height: 4,
                ext: "webp",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .unwrap();
    let file = root.join(asset.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    assert!(file.exists());
    let replaced = db.replace_asset_bytes(
        &root,
        &asset.uid,
        bytes,
        "webp",
        "lossy",
        bytes.len() as u64,
        "webp",
        "high",
    );
    assert_eq!(
        replaced.as_deref(),
        Some(asset.rel_path.as_str()),
        "同一路径应回旧路径"
    );
    assert!(file.exists(), "字节没变时不能把文件删掉");
    let rel: String = db
        .conn
        .query_row(
            "SELECT rel_path FROM asset WHERE uid = ?1",
            [&asset.uid],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rel, asset.rel_path);
    let _ = std::fs::remove_dir_all(&root);
}

/// 孤儿清理：没人引用的行与文件都删掉，还被卡片引用的一个不能动。
#[test]
fn sweep_orphans_removes_unreferenced_blobs_only() {
    let root = temp_root("sweep");
    let db_path = root.join("t.sqlite3");
    let mut db = Db::open_at(&db_path).unwrap();
    // 一张没人引用的（ref_count 保持 0）
    let orphan = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: b"orphan-image",
                width: 4,
                height: 4,
                ext: "webp",
                codec: "lossless",
                orig_bytes: 0,
                orig_ext: "",
                tier: "lossless",
            },
        )
        .unwrap();
    let orphan_file = root.join(orphan.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    assert!(orphan_file.exists());
    // 一张被卡片引用的（ref_count 1）
    let kept = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: b"used-image",
                width: 5,
                height: 5,
                ext: "webp",
                codec: "lossless",
                orig_bytes: 0,
                orig_ext: "",
                tier: "lossless",
            },
        )
        .unwrap();
    db.bump_asset(&kept.uid, 1);
    let kept_file = root.join(kept.rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    // 盘上一个认不出来的残留文件名（没有任何行）与一个写了一半的 .tmp
    let loose = root.join("data").join("images").join("zz");
    std::fs::create_dir_all(&loose).unwrap();
    let loose_file = loose.join(format!("{}.webp", "a".repeat(64)));
    std::fs::write(&loose_file, b"loose").unwrap();
    let tmp_file = loose.join(format!("{}.png.tmp", "b".repeat(64)));
    std::fs::write(&tmp_file, b"half").unwrap();

    let (rows, files, _freed) = db.sweep_orphans(&root);
    assert_eq!(rows, 1, "只删那一行没人引用的");
    assert!(!orphan_file.exists(), "孤儿的文件要删掉");
    assert!(kept_file.exists(), "还被卡片使用的文件不能删");
    assert!(!loose_file.exists(), "盘上没人认领的文件要删掉");
    assert!(!tmp_file.exists(), "写了一半的 .tmp 要删掉");
    assert!(files >= 3, "至少删了孤儿、残留、临时文件：{files}");
    // 再跑一次：没有可删的了（幂等）
    let (rows_again, files_again, _) = db.sweep_orphans(&root);
    assert_eq!((rows_again, files_again), (0, 0), "第二次不该再删东西");
    let _ = std::fs::remove_dir_all(&root);
}

/// 同一份内容还有存活行在用 → 文件不算孤儿。
#[test]
fn blob_in_use_sees_live_rows() {
    let root = temp_root("blob-in-use");
    let db_path = root.join("t.sqlite3");
    let mut db = Db::open_at(&db_path).unwrap();
    let asset = db
        .store_asset(
            &root,
            NewAsset {
                kind: AssetKind::Image,
                bucket: "data/images",
                bytes: b"in-use-bytes",
                width: 3,
                height: 3,
                ext: "webp",
                codec: "kept",
                orig_bytes: 0,
                orig_ext: "",
                tier: "",
            },
        )
        .unwrap();
    assert!(db.blob_in_use(&asset.sha256));
    assert!(!db.blob_in_use(&"0".repeat(64)));
    let _ = std::fs::remove_dir_all(&root);
}
