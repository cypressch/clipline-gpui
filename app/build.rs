//! 构建脚本：把窗口/任务栏图标与版本信息嵌进 exe。
//!
//! 做法：按 Cargo 给的版本号现场生成一份 .rc，再用 Windows SDK 的 `rc.exe`
//! 编成 .res 交给链接器（`cargo:rustc-link-arg`）。刻意不引入 winresource /
//! embed-resource 这类额外依赖——本项目只用 windows / serde / image 那几样。
//!
//! 注意：`rc.exe` 来自 Windows SDK，本项目统一用 `scripts\build.bat` 构建
//! （内部先 call vcvars64.bat），所以它在 PATH 上；找不到时会直接报错并给出
//! 可行做法，不静默跳过（静默跳过=打包漏图标，最难发现的那种 bug）。

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    let manifest_dir = PathBuf::from(env("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env("OUT_DIR"));
    emit_build_stamp(&manifest_dir);
    let version = env("CARGO_PKG_VERSION");
    let (major, minor, patch) = version_parts(&version);
    let icon = manifest_dir.join("assets").join("icon.ico");
    if !icon.exists() {
        panic!("找不到图标文件：{}", icon.display());
    }

    // 1) 生成 .rc：图标 + 版本信息（版本号跟随 Cargo.toml）。
    let rc_path = out_dir.join("clipline.rc");
    let rc_text = format!(
        r#"// 由 build.rs 生成，请勿手改。
1 ICON "{icon}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "ClipLine"
      VALUE "FileDescription", "ClipLine clipboard history"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "clipline-gpui"
      VALUE "LegalCopyright", "Apache-2.0"
      VALUE "OriginalFilename", "ClipLine-GPUI.exe"
      VALUE "ProductName", "ClipLine"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = icon.display().to_string().replace('\\', "\\\\"),
    );
    std::fs::write(&rc_path, rc_text).expect("写入 .rc 失败");

    // 2) 用 rc.exe 编成 .res，再把 .res 塞给链接器。
    let rc_exe = find_rc_exe();
    let res_path = out_dir.join("clipline.res");
    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/c")
        .arg("65001")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .unwrap_or_else(|err| {
            panic!(
                "调用 rc.exe 失败（{}）：{err}。用 scripts\\build.bat 构建可保证 SDK 在 PATH 上。",
                rc_exe.display()
            )
        });
    if !status.success() {
        panic!("rc.exe 编译资源失败，退出码 {status}");
    }
    println!("cargo:rustc-link-arg={}", res_path.display());
}

fn emit_build_stamp(dir: &Path) {
    let output = |args: &[&str]| {
        let result = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .ok()?;
        result
            .status
            .success()
            .then(|| String::from_utf8_lossy(&result.stdout).trim().to_owned())
    };
    for file in ["HEAD", "packed-refs"] {
        if let Some(path) = output(&["rev-parse", "--path-format=absolute", "--git-path", file]) {
            if Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
    if let Some(reference) = output(&["symbolic-ref", "-q", "HEAD"]) {
        if let Some(path) = output(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            &reference,
        ]) {
            if Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
    if let Some(stamp) = output(&["show", "-s", "--format=%cs · %h", "HEAD"]) {
        println!("cargo:rustc-env=CLIPLINE_BUILD_STAMP={stamp}");
    }
}

/// 读一个必需的环境变量；缺了就立刻炸，别让打包产物悄悄少东西。
fn env(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("缺少环境变量 {key}（只能在 cargo 构建里运行）"))
}

/// 把版本拆成 (major, minor, patch)；带预发布后缀时只取数字部分。
fn version_parts(version: &str) -> (u32, u32, u32) {
    let core = version.split(['-', '+']).next().unwrap_or_default();
    let mut parts = core.split('.').map(|part| part.parse::<u32>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

/// 找 rc.exe：先信 PATH（vcvars 已经设好），再退到 Windows Kits 里最新的 x64 版。
fn find_rc_exe() -> PathBuf {
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return PathBuf::from("rc.exe");
    }
    let kits = std::env::var("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("C:\\Program Files (x86)"));
    let bin = kits.join("Windows Kits").join("10").join("bin");
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(&bin)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path().join("x64").join("rc.exe"))
        .filter(|path| path.exists())
        .collect();
    // 版本目录按名字排序取最后一个，基本就是最新 SDK。
    candidates.sort();
    candidates
        .pop()
        .unwrap_or_else(|| Path::new("rc.exe").to_path_buf())
}
