//! 只访问官方 GitHub 发布；下载校验与安装均由显式操作触发。

use serde::Deserialize;
#[cfg(test)]
use clip_store::settings::Frequency;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    fs,
    io::{self, Read, Write},
    sync::LazyLock,
    time::{Duration, Instant},
};
use url::Url;

static UPDATE_AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(4))
        .timeout_read(Duration::from_secs(4))
        .timeout_write(Duration::from_secs(4))
        .user_agent(&format!("ClipLine/{} (+{HOME})", clip_core::version::VERSION))
        .build()
});

pub const HOME: &str = "https://github.com/cypressch/clipline-gpui";
pub const RELEASES: &str = "https://github.com/cypressch/clipline-gpui/releases";
const API: &str = "https://api.github.com/repos/cypressch/clipline-gpui/releases/latest";
const EXE: &str = "ClipLine-GPUI.exe";
/// 资产名大小写不敏感：早期发布用过小写名，仍能识别。
fn is_exe_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(EXE)
}
const MAX_EXE: u64 = 256 * 1024 * 1024;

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
    let version = parse_version(&release.tag_name).ok_or("Invalid release version")?;
    let local = parse_version(local).ok_or("Invalid local version")?;
    if !version.cmp_precedence(&local).is_gt()
        || parse_version(skipped).is_some_and(|skip| skip.cmp_precedence(&version).is_eq())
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
    // 完整保留更新条目，校验值单独处理，不列入更新说明。
    let notes = body
        .lines()
        .map(|s| s.trim().trim_start_matches(['#', '-', '*', ' ']))
        .filter(|s| !s.is_empty() && !s.starts_with("SHA256:"))
        .map(str::to_owned)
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

fn get(
    raw: &str,
    limit: u64,
    timeout: Duration,
    on_chunk: impl FnMut(&[u8], u64) -> Result<(), String>,
) -> Result<u64, String> {
    let mut url = Url::parse(raw).map_err(|e| e.to_string())?;
    let started = Instant::now();
    for _ in 0..=4 {
        // GitHub 下载会跳 CDN；每一跳都先核对 HTTPS 和主机白名单。
        if !allowed(&url) {
            return Err("Unsupported update URL".into());
        }
        let remaining = timeout
            .checked_sub(started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or("Update request timed out")?;
        let mut request = UPDATE_AGENT.get(url.as_str()).timeout(remaining);
        if url.as_str() == API {
            request = request.set("Accept", "application/vnd.github+json");
        }
        let response = match request.call() {
            Ok(response) | Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(err)) => {
                return Err(format!("Update request failed: {:?}", err.kind()));
            }
        };
        match response.status() {
            200 => return read_body(response.into_reader(), limit, on_chunk),
            301 | 302 | 303 | 307 | 308 => {
                let location = response
                    .header("Location")
                    .ok_or("Missing update redirect URL")?;
                url = url
                    .join(location)
                    .map_err(|_| "Invalid update redirect URL")?;
            }
            code => return Err(format!("HTTP {code}")),
        }
    }
    Err("Too many update redirects".into())
}

fn read_body(
    mut body: impl Read,
    limit: u64,
    mut on_chunk: impl FnMut(&[u8], u64) -> Result<(), String>,
) -> Result<u64, String> {
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0;
    loop {
        let n = body
            .read(&mut buf)
            .map_err(|err| format!("Update response read failed: {:?}", err.kind()))?;
        if n == 0 {
            return Ok(total);
        }
        total += n as u64;
        if total > limit {
            return Err("Update response exceeds its size limit".into());
        }
        on_chunk(&buf[..n], total)?;
    }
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
fn retry_check<T>(
    mut fetch: impl FnMut() -> Result<T, String>,
    mut wait: impl FnMut(Duration),
) -> Result<T, String> {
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
    available(release, clip_core::version::VERSION, skipped, writable)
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
    let dir = clip_store::paths::data_dir().join("update");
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
            clip_store::paths::log_dir().join("update.log"),
        )
        .creation_flags(0x08000000)
        .spawn()?;
    // 复制品交给替换进程收尾，原始临时文件仍由本进程清理。
    let _ = path.disable_cleanup(true);
    Ok(())
}

fn parse_version(tag: &str) -> Option<semver::Version> {
    let tag = tag.trim();
    semver::Version::parse(tag.strip_prefix(['v', 'V']).unwrap_or(tag)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_release_tags_by_semver_precedence() {
        let v = |s| parse_version(s).unwrap();
        assert!(v("V2.1.0") > v("2.0.9"));
        assert!(v("2.1.0-rc.10") > v("2.1.0-rc.2"));
        assert!(v("2.1.0") > v("2.1.0-rc.10"));
        assert_eq!(
            v("2.1.0+build").cmp_precedence(&v("v2.1.0")),
            std::cmp::Ordering::Equal
        );
        assert!(parse_version("v2.01.0").is_none());
    }

    #[test]
    fn check_recovers_from_first_request_failure() {
        let mut results = [Err("HTTP 503".into()), Ok(42)].into_iter();
        let mut delays = Vec::new();
        assert_eq!(
            retry_check(|| results.next().unwrap(), |d| delays.push(d)),
            Ok(42)
        );
        assert_eq!(delays, [Duration::from_millis(250)]);
    }

    #[test]
    fn check_stops_after_three_retries_or_on_client_error() {
        for (error, expected_calls) in [
            ("timeout", 4),
            ("HTTP 408", 4),
            ("HTTP 403", 1),
            ("HTTP 429", 1),
        ] {
            let mut calls = 0;
            let result = retry_check::<()>(
                || {
                    calls += 1;
                    Err(error.into())
                },
                |_| {},
            );
            assert_eq!(result, Err(error.into()));
            assert_eq!(calls, expected_calls);
        }
    }

    #[test]
    fn frequencies_and_old_settings() {
        let hour = 3_600_000;
        let day = 24 * hour;
        for (frequency, hours) in [
            (Frequency::Daily, 24),
            (Frequency::Hourly, 1),
            (Frequency::ThreeHours, 3),
        ] {
            assert!(!frequency.due(day, (day + hour * hours) - 1));
            assert!(frequency.due(day, day + hour * hours));
        }
        assert!(!Frequency::Never.due(0, u64::MAX));
        let old: clip_store::settings::Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.update_check, Frequency::Daily);
        for (legacy, frequency) in [("three", Frequency::Hourly), ("weekly", Frequency::ThreeHours)] {
            let old: clip_store::settings::Settings =
                serde_json::from_value(serde_json::json!({ "update_check": legacy })).unwrap();
            assert_eq!(old.update_check, frequency);
        }
        let saved = clip_store::settings::Settings {
            update_check: Frequency::Never,
            update_last_check: day,
            update_skipped: "2.0.0".into(),
            ..old
        };
        let restored: clip_store::settings::Settings =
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
    fn available_keeps_all_release_notes_without_truncating_long_lines() {
        let long_note = "较长的更新说明".repeat(32);
        let hash = "a".repeat(64);
        let release = Release {
            tag_name: "v2.0.1".into(),
            body: Some(format!(
                "## 新增\r\n- {long_note}\r\n\r\n## 修复\r\n- 最后一条更新说明\r\nSHA256: {hash}"
            )),
            published_at: None,
            assets: vec![],
        };

        let update = available(release, "2.0.0", "", true).unwrap().unwrap();
        assert_eq!(update.notes, ["新增", &long_note, "修复", "最后一条更新说明"]);
        assert_eq!(update.digest.as_deref(), Some(hash.as_str()));
    }

    #[test]
    fn streams_update_bytes_and_stops_at_limit_or_cancellation() {
        let body = [42; 70_000];
        let mut counts = Vec::new();
        assert_eq!(
            read_body(&body[..], body.len() as u64, |_, total| {
                counts.push(total);
                Ok(())
            }),
            Ok(70_000)
        );
        assert_eq!(counts, [65_536, 70_000]);
        assert_eq!(
            read_body(&body[..], 5, |_, _| panic!(
                "must not forward oversized data"
            )),
            Err("Update response exceeds its size limit".into())
        );
        assert_eq!(
            read_body(&body[..], 70_000, |_, _| Err("Download cancelled".into())),
            Err("Download cancelled".into())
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
