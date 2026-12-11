//! 开机自启动：读写 HKCU 的 Run 键。
//!
//! 用 reg.exe 而不是注册表 API，少引一个 windows 特性，够用且好排查。
//! 值名固定为 ClipLineGPUI，指向当前可执行文件。

use std::os::windows::process::CommandExt;
use std::path::PathBuf;

/// 注册表值名。
const VALUE_NAME: &str = "ClipLineGPUI";
/// Run 键路径。
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
/// 子进程不弹黑框。
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 当前可执行文件路径。
fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ClipLine-GPUI.exe"))
}

/// 查询是否已开启开机自启动。
pub fn enabled() -> bool {
    let output = std::process::Command::new("reg")
        .args(["query", RUN_KEY, "/v", VALUE_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match output {
        Ok(output) => output.status.success(),
        Err(_) => false,
    }
}

/// 开启或关闭开机自启动；失败返回错误文本。
pub fn set(enable: bool) -> Result<(), String> {
    let mut command = std::process::Command::new("reg");
    if enable {
        let value = format!("\"{}\"", exe_path().display());
        command.args([
            "add", RUN_KEY, "/v", VALUE_NAME, "/t", "REG_SZ", "/d", &value, "/f",
        ]);
    } else {
        command.args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"]);
    }
    let output = command
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|err| format!("调用 reg 失败：{err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}
