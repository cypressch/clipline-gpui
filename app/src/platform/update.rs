//! 只访问官方 GitHub 发布；下载校验与安装均由显式操作触发。

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    fs,
    io::{self, Write},
    ptr,
    time::{Duration, Instant},
};
use url::Url;
use windows::{
    Win32::Networking::WinHttp::*,
    core::{PCWSTR, w},
};

pub const HOME: &str = "https://github.com/cypressch/clipline-gpui";
pub const RELEASES: &str = "https://github.com/cypressch/clipline-gpui/releases";
const API: &str = "https://api.github.com/repos/cypressch/clipline-gpui/releases/latest";
const EXE: &str = "ClipLine-GPUI.exe";
/// 资产名大小写不敏感：早期发布用过小写名，仍能识别。
fn is_exe_name(name: &str) -> bool { name.eq_ignore_ascii_case(EXE) }
const MAX_EXE: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Frequency {
    Daily,
    Three,
    #[default]
    Weekly,
    Never,
}

impl Frequency {
    pub fn due(self, last: u64, now: u64) -> bool {
        let days = match self {
            Self::Daily => 1,
            Self::Three => 3,
            Self::Weekly => 7,
            Self::Never => return false,
        };
        last == 0 || last > now || now - last >= days * 86_400_000
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
    digest: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    body: Option<String>,
    published_at: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Clone, Debug)]
pub struct Available {
    pub version: String,
    pub date: String,
    pub notes: Vec<String>,
    asset: Option<Asset>,
    digest: Option<String>,
    checksum: Option<String>,
    writable: bool,
}

impl Available {
    pub fn size(&self) -> Option<u64> {
        self.asset.as_ref().map(|asset| asset.size)
    }
    pub fn can_download(&self) -> bool {
        self.writable && self.asset.is_some() && (self.digest.is_some() || self.checksum.is_some())
    }
}

fn digest(value: &str) -> Option<String> {
    let value = value.trim();
    (value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| value.to_ascii_lowercase())
}

fn available(
    release: Release,
    local: &str,
    skipped: &str,
    writable: bool,
) -> Result<Option<Available>, String> {
    let version = crate::version::parse(&release.tag_name).ok_or("Invalid release version")?;
    let local = crate::version::parse(local).ok_or("Invalid local version")?;
    if !version.cmp_precedence(&local).is_gt()
        || crate::version::parse(skipped).is_some_and(|skip| skip.cmp_precedence(&version).is_eq())
    {
        return Ok(None);
    }
    // 下载入口用固定包名；其余资产留给发布页，不猜测哪个 exe 可以执行。
    let asset = release
        .assets
        .iter()
        .find(|a| {
            is_exe_name(&a.name)
                && (1..=MAX_EXE).contains(&a.size)
                && valid_asset_url(&a.browser_download_url)
        })
        .cloned();
    let body = release.body.unwrap_or_default();
    let digest = asset
        .as_ref()
        .and_then(|a| a.digest.as_deref())
        .and_then(|d| d.strip_prefix("sha256:"))
        .and_then(digest)
        .or_else(|| {
            body.lines()
                .find_map(|line| line.trim().strip_prefix("SHA256:").and_then(digest))
        });
    let checksum = release
        .assets
        .iter()
        .find(|a| {
            a.name.eq_ignore_ascii_case("ClipLine-GPUI.exe.sha256")
                && a.size <= 4096
                && valid_asset_url(&a.browser_download_url)
        })
        .map(|a| a.browser_download_url.clone());
    let notes = body
        .lines()
        .map(|s| s.trim().trim_start_matches(['#', '-', '*', ' ']))
        .filter(|s| !s.is_empty() && !s.starts_with("SHA256:"))
        .take(3)
        .map(|s| s.chars().take(160).collect())
        .collect();
    Ok(Some(Available {
        version: version.to_string(),
        date: release
            .published_at
            .unwrap_or_default()
            .split('T')
            .next()
            .unwrap_or_default()
            .chars()
            .take(10)
            .collect(),
        notes,
        asset,
        digest,
        checksum,
        writable,
    }))
}

fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some(
                "api.github.com"
                    | "github.com"
                    | "objects.githubusercontent.com"
                    | "release-assets.githubusercontent.com"
            )
        )
}

fn valid_asset_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|url| {
        allowed(&url)
            && url.host_str() == Some("github.com")
            && url
                .path()
                .starts_with("/cypressch/clipline-gpui/releases/download/")
    })
}

struct Handle(*mut core::ffi::c_void);
impl Handle {
    fn new(raw: *mut core::ffi::c_void) -> Result<Self, String> {
        if raw.is_null() {
            Err(windows::core::Error::from_thread().to_string())
        } else {
            Ok(Self(raw))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn header(request: &Handle, name: u32) -> Result<String, String> {
    let mut text = [0u16; 4096];
    let mut size = (text.len() * 2) as u32;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            name,
            PCWSTR::null(),
            Some(text.as_mut_ptr().cast()),
            &mut size,
            ptr::null_mut(),
        )
    }
    .map_err(|e| e.to_string())?;
    String::from_utf16(&text[..size as usize / 2]).map_err(|e| e.to_string())
}

fn get(
    raw: &str,
    limit: u64,
    timeout: Duration,
    mut on_chunk: impl FnMut(&[u8], u64) -> Result<(), String>,
) -> Result<u64, String> {
    let mut url = Url::parse(raw).map_err(|e| e.to_string())?;
    let ua = wide(&format!("ClipLine/{} (+{HOME})", crate::version::VERSION));
    let started = Instant::now();
    let headers: Vec<_> = "Accept: application/vnd.github+json\r\n"
        .encode_utf16()
        .collect();
    unsafe {
        let session = Handle::new(WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        for _ in 0..=4 {
            if !allowed(&url) {
                return Err("Unsupported update URL".into());
            }
            let remaining = timeout
                .checked_sub(started.elapsed())
                .ok_or("Update request timed out")?;
            let ms = remaining.as_millis().clamp(1, 4000) as i32;
            WinHttpSetTimeouts(session.0, ms, ms, ms, ms).map_err(|e| e.to_string())?;
            let host = wide(url.host_str().ok_or("Missing update host")?);
            let connect = Handle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), 443, 0))?;
            let target = wide(&url[url::Position::BeforePath..url::Position::AfterQuery]);
            let request = Handle::new(WinHttpOpenRequest(
                connect.0,
                w!("GET"),
                PCWSTR(target.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                ptr::null(),
                WINHTTP_FLAG_SECURE,
            ))?;
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&WINHTTP_DISABLE_REDIRECTS.to_ne_bytes()),
            )
            .map_err(|e| e.to_string())?;
            WinHttpSendRequest(
                request.0,
                (url.as_str() == API).then_some(headers.as_slice()),
                None,
                0,
                0,
                0,
            )
            .map_err(|e| e.to_string())?;
            WinHttpReceiveResponse(request.0, ptr::null_mut()).map_err(|e| e.to_string())?;
            match header(&request, WINHTTP_QUERY_STATUS_CODE)?.as_str() {
                "200" => {}
                "301" | "302" | "303" | "307" | "308" => {
                    url = url
                        .join(&header(&request, WINHTTP_QUERY_LOCATION)?)
                        .map_err(|e| e.to_string())?;
                    continue;
                }
                code => return Err(format!("HTTP {code}")),
            }
            let mut buf = [0u8; 64 * 1024];
            let mut total = 0;
            loop {
                if started.elapsed() >= timeout {
                    return Err("Update request timed out".into());
                }
                let mut read = 0;
                WinHttpReadData(
                    request.0,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut read,
                )
                .map_err(|e| e.to_string())?;
                if read == 0 {
                    return Ok(total);
                }
                total += u64::from(read);
                if total > limit {
                    return Err("Update response exceeds its size limit".into());
                }
                on_chunk(&buf[..read as usize], total)?;
            }
        }
    }
    Err("Too many update redirects".into())
}

fn bytes(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    get(url, limit, Duration::from_secs(8), |chunk, _| {
        bytes.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(bytes)
}

const CHECK_RETRIES: usize = 3;

/// 只重试版本元数据请求，不重试解析、下载或安装；留出短暂恢复时间。
fn retry_check<T>(mut fetch: impl FnMut() -> Result<T, String>, mut wait: impl FnMut(Duration)) -> Result<T, String> {
    for attempt in 0..CHECK_RETRIES {
        match fetch() {
            // 4xx 通常需要处理权限、限流或 URL，不在这里重复请求。
            Err(err) if err != "HTTP 408" && err.starts_with("HTTP 4") => return Err(err),
            Err(_) => wait(Duration::from_millis(250 << attempt)),
            ok => return ok,
        }
    }
    fetch()
}

pub fn check(skipped: &str) -> Result<Option<Available>, String> {
    let json = retry_check(|| bytes(API, 1024 * 1024), std::thread::sleep)?;
    let release = serde_json::from_slice(&json).map_err(|e| e.to_string())?;
    let writable = std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.parent().map(|dir| {
                tempfile::Builder::new()
                    .prefix(".clipline-write-")
                    .tempfile_in(dir)
                    .is_ok()
            })
        })
        .unwrap_or(false);
    available(release, crate::version::VERSION, skipped, writable)
}

pub struct Verified {
    file: tempfile::NamedTempFile,
    size: u64,
    digest: String,
}

fn verify(
    actual: u64,
    size: u64,
    hash: impl std::fmt::LowerHex,
    expected: &str,
) -> Result<(), String> {
    if actual != size || format!("{hash:x}") != expected {
        return Err("Update size or SHA-256 mismatch".into());
    }
    Ok(())
}

pub fn download(release: &Available, progress: &AtomicU64) -> Result<Verified, String> {
    if !release.can_download() {
        return Err("No verifiable update package".into());
    }
    let asset = release.asset.as_ref().ok_or("Missing update package")?;
    let expected = match &release.digest {
        Some(digest) => digest.clone(),
        None => {
            let data = bytes(release.checksum.as_deref().ok_or("Missing checksum")?, 4096)?;
            std::str::from_utf8(&data)
                .ok()
                .and_then(|s| s.split_whitespace().next())
                .and_then(digest)
                .ok_or("Invalid SHA-256 checksum")?
        }
    };
    let dir = crate::storage::data_dir().join("update");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut file = tempfile::Builder::new()
        .prefix("clipline-")
        .suffix(".exe.part")
        .tempfile_in(dir)
        .map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let actual = get(
        &asset.browser_download_url,
        asset.size,
        Duration::from_secs(300),
        |chunk, read| {
            if progress.load(Ordering::Relaxed) == u64::MAX {
                return Err("Download cancelled".into());
            }
            file.write_all(chunk).map_err(|e| e.to_string())?;
            hasher.update(chunk);
            let _ = progress.try_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                (old != u64::MAX).then_some(read)
            });
            Ok(())
        },
    )?;
    verify(actual, asset.size, hasher.finalize(), &expected)?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    Ok(Verified {
        file,
        size: actual,
        digest: expected,
    })
}

/// 只把当前 exe 当目标；路径通过环境传递，不拼进命令行。先准备同盘副本，
/// 再由系统原子替换并留备份，复制失败不会碰旧 exe。
pub fn restart(staged: &Verified) -> io::Result<()> {
    use std::io::{Read, Seek};
    use std::os::windows::process::CommandExt;
    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| io::Error::other("Missing executable directory"))?;
    let mut source = staged.file.reopen()?;
    source.rewind()?;
    let mut target = tempfile::Builder::new()
        .prefix(".clipline-update-")
        .tempfile_in(dir)?;
    // 从持有的文件句柄读取，并重新校验复制的字节；不信任路径仍指向原下载。
    let mut hash = Sha256::new();
    let mut reader = source.take(staged.size + 1);
    let mut buf = [0u8; 64 * 1024];
    let mut size = 0;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        target.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        size += n as u64;
    }
    verify(size, staged.size, hash.finalize(), &staged.digest).map_err(io::Error::other)?;
    target.as_file().sync_all()?;
    let mut path = target.into_temp_path();
    // 先打开当前进程对象，再等它退出；等待有上限，不影响其他同名进程。
    let script = r#"$ErrorActionPreference='Stop'; $exe=$env:CLIPLINE_UPDATE_EXE; $src=$env:CLIPLINE_UPDATE_SRC; try { $p=Get-Process -Id ([int]$env:CLIPLINE_UPDATE_PID) -ErrorAction SilentlyContinue; if($p -and -not $p.WaitForExit(15000)){throw 'Exit timeout'}; if((Get-FileHash -LiteralPath $src -Algorithm SHA256).Hash -ne $env:CLIPLINE_UPDATE_SHA){throw 'Staged update SHA-256 mismatch'}; for($i=0;$i -lt 8;$i++){try{[IO.File]::Replace($src,$exe,($exe+'.bak')); break}catch [IO.IOException]{if($i -eq 7){throw}; Start-Sleep -Milliseconds 250}}; Start-Process -FilePath $exe -WorkingDirectory ([IO.Path]::GetDirectoryName($exe)) } catch { [IO.File]::AppendAllText($env:CLIPLINE_UPDATE_LOG,($_.ToString()+[Environment]::NewLine)) } finally { if([IO.File]::Exists($src)){[IO.File]::Delete($src)} }"#;
    let powershell = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| io::Error::other("Missing Windows directory"))?
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    std::process::Command::new(powershell)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("CLIPLINE_UPDATE_EXE", exe)
        .env("CLIPLINE_UPDATE_SRC", path.as_os_str())
        .env("CLIPLINE_UPDATE_PID", std::process::id().to_string())
        .env("CLIPLINE_UPDATE_SHA", &staged.digest)
        .env(
            "CLIPLINE_UPDATE_LOG",
            crate::storage::log_dir().join("update.log"),
        )
        .creation_flags(0x08000000)
        .spawn()?;
    // 复制品交给替换进程收尾，原始临时文件仍由本进程清理。
    let _ = path.disable_cleanup(true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_recovers_from_first_request_failure() {
        let mut results = [Err("HTTP 503".into()), Ok(42)].into_iter();
        let mut delays = Vec::new();
        assert_eq!(retry_check(|| results.next().unwrap(), |d| delays.push(d)), Ok(42));
        assert_eq!(delays, [Duration::from_millis(250)]);
    }

    #[test]
    fn check_stops_after_three_retries_or_on_client_error() {
        for (error, expected_calls) in [("timeout", 4), ("HTTP 408", 4), ("HTTP 403", 1), ("HTTP 429", 1)] {
            let mut calls = 0;
            let result = retry_check::<()>(|| {
                calls += 1;
                Err(error.into())
            }, |_| {});
            assert_eq!(result, Err(error.into()));
            assert_eq!(calls, expected_calls);
        }
    }

    #[test]
    fn frequencies_and_old_settings() {
        let day = 86_400_000;
        for (frequency, days) in [
            (Frequency::Daily, 1),
            (Frequency::Three, 3),
            (Frequency::Weekly, 7),
        ] {
            assert!(!frequency.due(day, day * (days + 1) - 1));
            assert!(frequency.due(day, day * (days + 1)));
        }
        assert!(!Frequency::Never.due(0, u64::MAX));
        let old: crate::storage::Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.update_check, Frequency::Weekly);
        let saved = crate::storage::Settings {
            update_check: Frequency::Never,
            update_last_check: day,
            update_skipped: "2.0.0".into(),
            ..old
        };
        let restored: crate::storage::Settings =
            serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert_eq!(
            (
                restored.update_check,
                restored.update_last_check,
                restored.update_skipped
            ),
            (Frequency::Never, day, "2.0.0".into())
        );
    }

    #[test]
    fn release_fixture_respects_skip_and_requires_hash_and_writable_dir() {
        let fixture = |digest: Option<String>| Release {
            tag_name: "v2.0.1".into(),
            body: Some("# What's new\n- Fix".into()),
            published_at: None,
            assets: vec![Asset {
                name: EXE.into(),
                size: 42,
                browser_download_url: format!("{RELEASES}/download/v2.0.1/{EXE}"),
                digest,
            }],
        };
        let hash = format!("sha256:{}", "a".repeat(64));
        for (writable, checksum, downloadable) in [
            (true, Some(hash.clone()), true),
            (false, Some(hash.clone()), false),
            (true, None, false),
        ] {
            assert_eq!(
                available(fixture(checksum), "2.0.0", "v2.0.0", writable)
                    .unwrap()
                    .unwrap()
                    .can_download(),
                downloadable
            );
        }
        assert!(
            available(fixture(Some(hash)), "2.0.0", "V2.0.1+tag", true)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn rejects_unofficial_endpoints_and_invalid_packages() {
        for url in [
            "http://github.com/x",
            "https://github.com.evil.test/x",
            "https://github.com@evil.test/x",
            "https://github.com:444/x",
        ] {
            assert!(!allowed(&Url::parse(url).unwrap()), "{url}");
        }
        assert!(allowed(
            &Url::parse("https://release-assets.githubusercontent.com/a").unwrap()
        ));
        assert!(!valid_asset_url(
            "https://github.com/another/project/releases/download/v2/ClipLine-GPUI.exe"
        ));
        let hash = Sha256::digest(b"fixture");
        assert!(verify(7, 7, hash, &format!("{hash:x}")).is_ok());
        assert!(verify(7, 8, hash, &format!("{hash:x}")).is_err());
        assert!(verify(7, 7, hash, &"0".repeat(64)).is_err());
    }
}
