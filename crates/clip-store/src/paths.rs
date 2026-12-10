//! 数据目录解析与路径布局。

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// 进程内缓存的数据根目录（只会探测一次，避免每次取路径都碰磁盘）。
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// 数据根目录：便携版是 exe 同级的 `ClipLineData`。
pub fn data_dir() -> PathBuf {
    DATA_DIR.get_or_init(resolve_data_dir).clone()
}

/// 解析数据根目录：环境变量优先，其次用户指定的目录（指针文件），再按 §2 的候选顺序找一个能写的。
fn resolve_data_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("CLIPLINE_DATA_DIR").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(custom);
        if let Err(err) = std::fs::create_dir_all(&path) {
            eprintln!("CLIPLINE_DATA_DIR 建不出来（{err}）：{}", path.display());
        }
        return path;
    }
    // 用户在「数据管理」里搬过数据目录：按指针走，搬走的盘不在了就继续往下找。
    if let Some(moved) = read_data_dir_pointer() {
        if writable_for_data(&moved) {
            return moved;
        }
        eprintln!("指定的数据目录不可用，改用下一处：{}", moved.display());
    }
    // 候选：exe 同级 → %LOCALAPPDATA% → 临时目录（最后一级基本一定能写）。
    let candidates = [
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("ClipLineData"))),
        std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("ClipLineData")),
        Some(std::env::temp_dir().join("ClipLineData")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if writable_for_data(&candidate) {
            return candidate;
        }
        eprintln!("数据目录不可写，改用下一处：{}", candidate.display());
    }
    std::env::temp_dir()
}

/// 数据目录指针文件：记「用户把数据搬到哪了」。
///
/// 不能放在数据目录里（那样等于写在要搬的东西里面），所以固定放 `%LOCALAPPDATA%\ClipLine\`。
/// 没有 LOCALAPPDATA 时退 `%APPDATA%`，再退 exe 同级。
pub fn data_dir_pointer_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(PathBuf::from))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("ClipLine").join("data-dir.txt")
}

/// 读指针文件；没写过、空文件或读不出来都算「没指定」。
fn read_data_dir_pointer() -> Option<PathBuf> {
    let text = std::fs::read_to_string(data_dir_pointer_path()).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(trimmed))
}

/// 写指针文件：下次启动就按这个目录找数据。
pub fn write_data_dir_pointer(dir: &Path) -> Result<(), String> {
    let path = data_dir_pointer_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("建指针目录失败：{e}"))?;
    }
    std::fs::write(&path, dir.display().to_string()).map_err(|e| format!("写数据目录指针失败：{e}"))
}

/// 清掉指针文件：数据目录回到默认探测顺序。
#[allow(dead_code)]
pub fn clear_data_dir_pointer() {
    let _ = std::fs::remove_file(data_dir_pointer_path());
}

/// 目录能不能真的用：建得出来 + 写一个探针文件再删掉。
///
/// 只看 `create_dir_all` 不够：U 盘写保护、只读共享目录都可能「建成功但写失败」。
fn writable_for_data(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write-probe");
    match std::fs::write(&probe, b"1") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 数据库文件：`<数据目录>/clipline.sqlite3`。
pub fn db_path() -> PathBuf {
    data_dir().join("clipline.sqlite3")
}

/// 设置文件：`<数据目录>/settings.json`。
pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

/// 图片目录：`<数据目录>/data/images`（原图 `images/<xx>/`、缩略图 `images/thumb/`）。
pub fn images_dir() -> PathBuf {
    data_dir().join("data").join("images")
}

/// 来源应用图标目录：`<数据目录>/data/icons`。
pub fn icons_dir() -> PathBuf {
    data_dir().join("data").join("icons")
}

/// 日志目录：`<数据目录>/log`。
pub fn log_dir() -> PathBuf {
    data_dir().join("log")
}

/// 把数据目录骨架建出来（幂等，启动时调一次）。
pub fn prepare_dirs() -> Result<(), String> {
    for dir in [data_dir(), images_dir(), icons_dir(), log_dir()] {
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建目录失败（{}）：{e}", dir.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 可写目录能通过探针、不可写路径（父级是文件）被判为不可用。
    #[test]
    fn writable_probe_rejects_unwritable_path() {
        let dir = std::env::temp_dir().join(format!("clipline-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(writable_for_data(&dir), "临时目录应可写");
        assert!(!dir.join(".write-probe").exists(), "探针文件要删掉");

        // 让「目录」的父级是一个文件，create_dir_all 必然失败。
        let blocker = std::env::temp_dir().join(format!("clipline-blocker-{}", std::process::id()));
        std::fs::write(&blocker, b"x").unwrap();
        assert!(!writable_for_data(&blocker.join("ClipLineData")));
        let _ = std::fs::remove_file(&blocker);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 子目录布局：图片与图标都在 data/ 下面，日志单独一层。
    #[test]
    fn layout_is_flattened_under_data() {
        // 只验证拼接规则，不碰真实数据目录。
        let root = Path::new("X:\\ClipLineData");
        assert_eq!(root.join("data").join("images"), root.join("data\\images"));
        assert!(root.join("data").join("icons").ends_with("data\\icons"));
        assert!(root.join("log").ends_with("log"));
    }
}
