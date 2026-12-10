//! 日志落盘：GUI 子系统没有控制台，把 stdout/stderr 直接接到日志文件上。
//!
//! 为什么要这么绕：这个程序是 `windows_subsystem = "windows"`（双击 exe 不弹终端），
//! 于是 `println!` / `eprintln!` 没有终端可写、关闭终端把进程带走的怪事也没了。
//! 但代码里大量日志还想留着查问题，所以启动时用 CreateFileW 打开日志文件，
//! 再用 `SetStdHandle` 把系统标准句柄指过去——Rust 每次写 stdout/stderr 都会
//! 重新取系统句柄，于是现有 `println!` / `eprintln!` 原样落盘，一行都不用改。
//!
//! 日志位置：`%APPDATA%\clipline.chenclub.top\clipline.log`，超过 2MB 时滚成 `.1`。

use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_ALWAYS,
};
use windows::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
use windows::core::HSTRING;

/// 单个日志文件的上限；超过就滚动成 `.1`，避免无限长大。
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

/// 安装日志：打开日志文件、接管标准输出与错误，并写一行启动标记。
///
/// 失败时静默返回（GUI 程序没有终端可报错，也不能因为日志失败就不启动）。
pub fn install() {
    let dir = clip_store::paths::log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("clipline.log");
    rotate_if_too_big(&path);

    let wide = HSTRING::from(path.to_string_lossy().to_string());
    // 追加写、允许别的进程读（方便边跑边看日志）。
    let handle = unsafe {
        CreateFileW(
            &wide,
            FILE_APPEND_DATA.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    match handle {
        Ok(handle) => {
            // 句柄交给系统标准句柄持有，进程退出前不关；两个都指向同一个文件。
            unsafe {
                let _ = SetStdHandle(STD_OUTPUT_HANDLE, handle);
                let _ = SetStdHandle(STD_ERROR_HANDLE, handle);
            }
            eprintln!(
                "=== ClipLine {} 启动 · {} ===",
                clip_core::version::VERSION,
                crate::storage::timefmt::day_and_time(now_ms())
            );
        }
        // 日志装不上就安静继续：不能因为写日志失败让程序打不开。
        Err(_) => {}
    }
}

/// 日志文件超过上限时滚成 `.1`（旧的 `.1` 直接覆盖）。
fn rotate_if_too_big(path: &std::path::Path) {
    let too_big = std::fs::metadata(path)
        .map(|meta| meta.len() > MAX_LOG_BYTES)
        .unwrap_or(false);
    if too_big {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
}

/// 当前 Unix 毫秒时间戳（只为日志时间用）。
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}
