use super::{Endpoint, Error, ProbeResult};
use crate::sync_batch;
use crate::sync_crypto::{KeyFile, Keys};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant, SystemTime},
};
use url::Url;
use zeroize::Zeroizing;

fn probe_existing<T>(
    existing: Result<T, Error>,
    folder: impl FnOnce() -> Result<(), Error>,
) -> Result<bool, Error> {
    match existing {
        Ok(_) => Ok(true),
        Err(Error::Http(404)) => folder().map(|()| false),
        Err(err) => Err(err),
    }
}

type Cooldowns = BTreeMap<String, (Instant, u32)>;
static COOLDOWNS: LazyLock<Mutex<Cooldowns>> = LazyLock::new(Mutex::default);
mod pacing;
mod cleanup;
pub(crate) use cleanup::{CLEANUP_ROOTS, CloudCleanup};
use pacing::{cooldown, penalize};
static CONTROL_AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    agent_builder(Duration::from_secs(15))
        .timeout(Duration::from_secs(45))
        .build()
});
static CHUNK_AGENT: LazyLock<ureq::Agent> =
    LazyLock::new(|| agent_builder(Duration::from_secs(120)).build());

fn agent_builder(io_timeout: Duration) -> ureq::AgentBuilder {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(io_timeout)
        .timeout_write(io_timeout)
        .redirects(0)
        .user_agent("ClipLine")
}

fn retry_after(value: Option<&str>, now: SystemTime) -> Duration {
    let seconds = value.and_then(|value| {
        let value = value.trim();
        value.parse::<u64>().ok().or_else(|| {
            let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
            Some(
                SystemTime::from(date)
                    .duration_since(now)
                    .unwrap_or_default()
                    .as_secs(),
            )
        })
    });
    Duration::from_secs(seconds.unwrap_or(60).clamp(1, 86_400))
}

impl Endpoint {
    #[cfg(test)]
    pub(super) fn loopback_fixture(address: std::net::SocketAddr) -> Self {
        assert!(address.ip().is_loopback());
        Self(Url::parse(&format!("http://{address}/dav/")).unwrap())
    }
    pub fn parse(raw: &str) -> Result<Self, Error> {
        let mut url = Url::parse(raw).map_err(|_| Error::Endpoint)?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Endpoint);
        }
        if !url.path().ends_with('/') {
            url.path_segments_mut()
                .map_err(|_| Error::Endpoint)?
                .push("");
        }
        Ok(Self(url))
    }

    fn target(&self, segments: &[&str], directory: bool) -> Result<Url, Error> {
        if segments.iter().any(|s| {
            s.is_empty()
                || s.len() > 128
                || matches!(*s, "." | "..")
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        }) {
            return Err(Error::Path);
        }
        let mut url = self.0.clone();
        if !segments.is_empty() {
            let mut path = url.path_segments_mut().map_err(|_| Error::Path)?;
            path.pop_if_empty();
            path.extend(segments.iter().copied());
            if directory {
                path.push("");
            }
        }
        Ok(url)
    }

    /// 多设备首次连接同一目录时，只允许一份 keyfile 成功创建；其他设备重读赢家的盐。
    pub fn unlock_or_initialize(
        &self,
        credentials: (&str, &str),
        password: &str,
    ) -> Result<Keys, Error> {
        unlock_with(password, |method, body| {
            self.request_bounded(method, &["keyfile.json"], credentials, body, 4096)
        })
    }

    pub(crate) fn unlock_existing(
        &self,
        credentials: (&str, &str),
        password: &str,
    ) -> Result<Keys, Error> {
        let bytes = self.request_bounded(Method::Get, &["keyfile.json"], credentials, &[], 4096)?;
        serde_json::from_slice::<KeyFile>(&bytes)
            .map_err(|_| Error::KeyFile)?
            .unlock(password)
            .map_err(Error::Unlock)
    }

    pub(crate) fn probe(
        &self,
        credentials: (&str, &str),
        password: Option<&str>,
    ) -> Result<ProbeResult, Error> {
        let folder = || {
            self.request_bounded(Method::Probe, &[], credentials, &[], 64 * 1024)
                .map(|_| ())
        };
        match password {
            None => folder().map(|()| ProbeResult::FolderReachable),
            Some(password) => probe_existing(self.unlock_existing(credentials, password), folder)
                .map(|verified| {
                    if verified {
                        ProbeResult::KeyVerified
                    } else {
                        ProbeResult::NoKeyFile
                    }
                }),
        }
    }

    pub(crate) fn namespace(&self, keys: &Keys, account: &str) -> String {
        keys.dav_namespace(self.0.as_str(), account)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// 只从服务器响应中取设备名，实际 GET 始终重新构造固定根路径。
    pub(super) fn list_heads(&self, credentials: (&str, &str)) -> Result<Vec<String>, Error> {
        self.list_stream_heads(credentials, &["heads"])
    }

    pub(super) fn list_stream_heads(&self, credentials: (&str, &str), path: &[&str]) -> Result<Vec<String>, Error> {
        let collection = self.target(path, true)?;
        match self.request_bounded(Method::List, path, credentials, &[], LIST_LIMIT) {
            Ok(xml) => parse_heads(&collection, &xml),
            Err(Error::Http(404)) => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    pub(super) fn list_files(
        &self,
        credentials: (&str, &str),
        path: &[&str],
        include: impl Fn(&str) -> bool,
    ) -> Result<Vec<String>, Error> {
        let collection = self.target(path, true)?;
        let xml = self.request_bounded(Method::List, path, credentials, &[], LIST_LIMIT)?;
        parse_files(&collection, &xml, 8192, include)
    }

    /// 只访问由调用方验证的当前同步根目录。
    pub fn request(
        &self,
        method: Method,
        path: &[&str],
        credentials: (&str, &str),
        body: &[u8],
        limit: clip_store::settings::SyncChunkSize,
    ) -> Result<Vec<u8>, Error> {
        if matches!(method, Method::Delete) {
            return Err(Error::Path);
        }
        self.request_bounded(method, path, credentials, body, limit.wire_bytes())
    }

    pub(super) fn request_bounded(
        &self,
        method: Method,
        path: &[&str],
        credentials: (&str, &str),
        body: &[u8],
        max: usize,
    ) -> Result<Vec<u8>, Error> {
        self.request_inner(method, path, credentials, body, max, false)
    }

    fn request_inner(
        &self, method: Method, path: &[&str], credentials: (&str, &str), body: &[u8], max: usize,
        cleanup: bool,
    ) -> Result<Vec<u8>, Error> {
        if cleanup && (!matches!(method, Method::Delete)
            || !matches!(path, [root] if cleanup::CLEANUP_ROOTS.contains(root))) {
            return Err(Error::Path);
        }
        if matches!(method, Method::Delete) && !cleanup && !deletable_path(path) {
            return Err(Error::Path);
        }
        if body.len() > max {
            return Err(Error::Limit);
        }
        if credentials.0.is_empty()
            || credentials.1.is_empty()
            || [credentials.0, credentials.1]
                .iter()
                .any(|s| s.len() > 4096 || s.chars().any(char::is_control))
        {
            return Err(Error::Credentials);
        }
        if path.is_empty() && !matches!(method, Method::List | Method::Probe) {
            return Err(Error::Path);
        }
        if !body.is_empty() && !matches!(method, Method::Put | Method::CreateFile) {
            return Err(Error::Path);
        }
        let body = if matches!(method, Method::List | Method::Probe) {
            b"<propfind xmlns=\"DAV:\"><prop><resourcetype/></prop></propfind>".as_slice()
        } else {
            body
        };
        let target = self.target(
            path,
            cleanup || matches!(method, Method::List | Method::CreateDirectory),
        )?;
        let agent = if matches!(path, ["objects", _, name] if name.ends_with(".bin")) {
            &*CHUNK_AGENT
        } else {
            &*CONTROL_AGENT
        };
        self.execute(agent, method, &target, credentials, body, max)
    }

    fn execute(
        &self,
        agent: &ureq::Agent,
        method: Method<'_>,
        target: &Url,
        credentials: (&str, &str),
        body: &[u8],
        max: usize,
    ) -> Result<Vec<u8>, Error> {
        // 同一服务器的测试、手动和后台请求共用冷却，不因换路径或建新 Endpoint 绕过。
        let origin = target.origin().ascii_serialization();
        let gate = pacing::origin_gate(&origin);
        let _request = gate.lock().unwrap_or_else(|e| e.into_inner());
        cooldown(&origin)?;
        // 真实端点只接受 HTTPS；回环 HTTP 替身无需为协议测试等待。
        if target.scheme() == "https" { pacing::pace_request(&origin); }
        let plain = Zeroizing::new(format!("{}:{}", credentials.0, credentials.1));
        let mut auth = Zeroizing::new(String::from("Basic "));
        BASE64.encode_string(plain.as_bytes(), &mut auth);
        let mut request = agent
            .request(method.verb(), target.as_str())
            .set("Authorization", &auth);
        let coordination_path = target.path().strip_prefix(self.0.path())
            .is_some_and(|path| path.starts_with("field/"));
        if coordination_path && matches!(method, Method::Get | Method::List) {
            request = request.set("Cache-Control", "no-cache, no-store");
        }
        request = match method {
            Method::List | Method::Probe => request
                .set(
                    "Depth",
                    if matches!(method, Method::List) {
                        "1"
                    } else {
                        "0"
                    },
                )
                .set("Content-Type", "application/xml; charset=utf-8"),
            Method::Put => request.set("Content-Type", "application/octet-stream"),
            Method::CreateFile => request
                .set("Content-Type", "application/octet-stream")
                .set("If-None-Match", "*"),
            Method::Move(destination) | Method::MoveReplace(destination) => {
                if destination.is_empty() {
                    return Err(Error::Path);
                }
                request
                    .set("Destination", self.target(destination, false)?.as_str())
                    .set(
                        "Overwrite",
                        if matches!(method, Method::MoveReplace(_)) {
                            "T"
                        } else {
                            "F"
                        },
                    )
            }
            _ => request,
        };
        let result = if !body.is_empty() || matches!(method, Method::Put | Method::CreateFile) {
            request.send_bytes(body)
        } else {
            request.call()
        };
        let response = match result {
            Ok(response) | Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(error)) => {
                // 不输出 ureq 错误原文，避免带入 URL 或服务端内容。
                eprintln!("WebDAV {} {target} 请求失败：{:?}", method.verb(), error.kind());
                return Err(Error::Transport);
            }
        };
        let status = u32::from(response.status());
        if matches!(status, 429 | 503) {
            let delay = penalize(&origin, status, retry_after(response.header("Retry-After"), SystemTime::now()));
            eprintln!("WebDAV {} {target} HTTP {status}：暂停请求 {} 秒", method.verb(), delay.as_secs());
            return Err(Error::Cooldown(status));
        }
        if matches!(status, 401 | 403) { self.invalidate_cached_keys(); }
        if !method.accepts(status) {
            // target 只来自已验证的 HTTPS 地址和协议路径，不含认证信息或查询串。
            eprintln!("WebDAV {} {target} HTTP {status}", method.verb());
            if let Method::Move(destination) | Method::MoveReplace(destination) = method {
                eprintln!("WebDAV MOVE 目标地址 {}", self.target(destination, false)?);
            }
            return Err(Error::Http(status));
        }
        if matches!(method, Method::Delete) {
            return Ok(Vec::new());
        }
        read_response(response, max).inspect_err(|error| {
            eprintln!("WebDAV {} {target} HTTP {status} 读取响应失败：{error:?}", method.verb());
        })
    }
}

fn unlock_with(
    password: &str,
    mut request: impl FnMut(Method<'_>, &[u8]) -> Result<Vec<u8>, Error>,
) -> Result<Keys, Error> {
    let decode = |data: &[u8]| {
        serde_json::from_slice::<KeyFile>(data)
            .map_err(|_| Error::KeyFile)?
            .unlock(password)
            .map_err(Error::Unlock)
    };
    match request(Method::Get, &[]) {
        Ok(data) => return decode(&data),
        Err(Error::Http(404)) => {}
        Err(error) => return Err(error),
    }
    let (file, keys) = KeyFile::create(password).map_err(Error::Unlock)?;
    let data = serde_json::to_vec(&file).map_err(|_| Error::KeyFile)?;
    match request(Method::CreateFile, &data) {
        Ok(_) => Ok(keys),
        Err(Error::Http(412)) => decode(&request(Method::Get, &[])?),
        Err(error) => Err(error),
    }
}

const LIST_LIMIT: usize = 1024 * 1024;
const MAX_HEADS: usize = 2048;

fn deletable_path(path: &[&str]) -> bool {
    match path {
        ["logs", device, name] => sync_batch::valid_device(device)
            && (super::bundle::loose_after(name).is_some() || super::bundle::Range::parse(name).is_some()),
        ["field", "logs", device, name] => sync_batch::valid_device(device)
            && super::bundle::loose_after(name).is_some(),
        [super::code_marks::ROOT, "logs", device, name] => sync_batch::valid_device(device)
            && (super::code_bundle::record_seq(name).is_some() || super::code_bundle::parse_name(name).is_some()),
        ["tmp", nonce] => nonce.len() == 48
            && nonce.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')),
        _ => false,
    }
}

fn parse_heads(collection: &Url, body: &[u8]) -> Result<Vec<String>, Error> {
    let names = parse_files(collection, body, MAX_HEADS, |name| {
        name.strip_suffix(".head.enc").is_some_and(sync_batch::valid_device)
    })?;
    Ok(names.into_iter().filter_map(|name| name.strip_suffix(".head.enc").map(str::to_owned)).collect())
}

fn parse_files(
    collection: &Url,
    body: &[u8],
    max: usize,
    include: impl Fn(&str) -> bool,
) -> Result<Vec<String>, Error> {
    parse_resources(collection, body, max, include, false)
}

fn parse_resources(
    collection: &Url, body: &[u8], max: usize, include: impl Fn(&str) -> bool, directories: bool,
) -> Result<Vec<String>, Error> {
    if body.len() > LIST_LIMIT {
        return Err(Error::Limit);
    }
    let xml = std::str::from_utf8(body).map_err(|_| Error::Listing)?;
    let options = roxmltree::ParsingOptions {
        nodes_limit: 32_768,
        ..Default::default()
    };
    let doc = roxmltree::Document::parse_with_options(xml, options).map_err(|_| Error::Listing)?;
    const DAV: &str = "DAV:";
    let root = doc.root_element();
    if !root.has_tag_name((DAV, "multistatus")) {
        return Err(Error::Listing);
    }
    let ok = |status: &str| status.split_ascii_whitespace().nth(1) == Some("200");
    let mut files = BTreeSet::new();
    for response in root
        .children()
        .filter(|n| n.has_tag_name((DAV, "response")))
    {
        let child = |tag| response.children().find(|n| n.has_tag_name((DAV, tag)));
        let Some(href) = child("href").and_then(|n| n.text()) else {
            continue;
        };
        let href = href.trim();
        // WebDAV 的 href 可为绝对 URI 或绝对路径，不接受相对遍历或带查询的资源。
        if !(href.starts_with('/') && !href.starts_with("//") || href.starts_with("https://"))
            || href.contains(['\\', '?', '#'])
            || href.split('/').any(|part| {
                matches!(part.to_ascii_lowercase().as_str(), "." | ".." | "%2e" | ".%2e" | "%2e." | "%2e%2e")
            })
        {
            continue;
        }
        let Ok(url) = collection.join(href) else {
            continue;
        };
        if url.origin() != collection.origin()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            continue;
        }
        let Some(name) = url.path().strip_prefix(collection.path()).map(|name| {
            if directories { name.strip_suffix('/').unwrap_or(name) } else { name }
        }).filter(|name| {
            !name.is_empty() && !name.contains('/') && include(name)
        })
        else {
            continue;
        };
        let successful = response
            .children()
            .filter(|n| n.has_tag_name((DAV, "propstat")))
            .any(|n| {
                n.children()
                    .find(|c| c.has_tag_name((DAV, "status")))
                    .and_then(|c| c.text())
                    .is_some_and(ok)
                    && n.children()
                        .filter(|c| c.has_tag_name((DAV, "prop")))
                        .flat_map(|p| p.children())
                        .any(|c| {
                            c.has_tag_name((DAV, "resourcetype")) && if directories {
                                c.children().any(|v| v.has_tag_name((DAV, "collection")))
                            } else {
                                !c.children().any(|v| v.is_element())
                            }
                        })
            });
        if successful && child("status").is_none_or(|n| n.text().is_some_and(ok)) {
            files.insert(name.to_owned());
            if files.len() > max {
                return Err(Error::Limit);
            }
        }
    }
    Ok(files.into_iter().collect())
}

#[cfg(test)]
#[test]
fn versioned_code_metadata_heads_are_invisible_to_body_listing() {
    let body = Url::parse("https://example.test/sync/heads/").unwrap();
    let meta = Url::parse("https://example.test/sync/code-meta-v1/heads/").unwrap();
    let xml = br#"<d:multistatus xmlns:d="DAV:">
        <d:response><d:href>/sync/heads/body-device.head.enc</d:href>
        <d:propstat><d:prop><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
        <d:response><d:href>/sync/code-meta-v1/heads/meta-device.head.enc</d:href>
        <d:propstat><d:prop><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
    </d:multistatus>"#;
    assert_eq!(parse_heads(&body, xml).unwrap(), ["body-device"]);
    assert_eq!(parse_heads(&meta, xml).unwrap(), ["meta-device"]);
}

#[cfg(test)]
#[test]
fn attempt_listing_keeps_only_successful_direct_collections() {
    let collection = Url::parse("https://example.test/dav/attempts/").unwrap();
    let xml = br#"<d:multistatus xmlns:d="DAV:">
        <d:response><d:href>/dav/attempts/00000002/</d:href>
        <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
        <d:response><d:href>/dav/attempts/00000003</d:href>
        <d:propstat><d:prop><d:resourcetype/></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
        <d:response><d:href>/dav/attempts/nested/00000004/</d:href>
        <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
    </d:multistatus>"#;
    assert_eq!(parse_resources(&collection, xml, 8, |_| true, true).unwrap(), ["00000002"]);
}

#[cfg(test)]
#[test]
fn delete_path_allows_only_protocol_logs_and_exact_temporary_names() {
    let nonce = "ab".repeat(24);
    assert!(deletable_path(&["tmp", &nonce]));
    assert!(deletable_path(&["logs", "sender", "bundle-0-2.log.enc"]));
    assert!(deletable_path(&["code-meta-v1", "logs", "sender", "1"]));
    assert!(deletable_path(&["code-meta-v1", "logs", "sender", "bundle-1-2.meta.enc"]));
    for name in ["0", "01", "bundle-0-2.meta.enc", "bundle-0-2.log.enc"] {
        assert!(!deletable_path(&["code-meta-v1", "logs", "sender", name]));
    }
    assert!(!deletable_path(&["logs", "sender", "bundle-1-2.meta.enc"]));
    assert!(!deletable_path(&["code-meta-v1", "heads", "sender.bundle"]));
    for path in [
        vec!["tmp"],
        vec!["tmp", "old-file"],
        vec!["tmp", &nonce, "nested"],
        vec!["heads", &nonce],
        vec!["tmp", "../outside"],
    ] {
        assert!(!deletable_path(&path));
    }
}

#[cfg(test)]
#[test]
fn log_listing_keeps_only_direct_regular_files_from_the_same_origin_and_directory() {
    let collection = Url::parse("https://example.test/sync/logs/sender/").unwrap();
    let mut xml = String::from(r#"<d:multistatus xmlns:d="DAV:">"#);
    for (href, resource_type) in [
        ("/sync/logs/sender/0.log.enc", ""),
        ("https://example.test/sync/logs/sender/bundle-1-9.log.enc", ""),
        ("https://other.test/sync/logs/sender/10.log.enc", ""),
        ("/sync/logs/other/10.log.enc", ""),
        ("/sync/logs/sender/nested/11.log.enc", ""),
        ("/sync/logs/sender/nested/../12.log.enc", ""),
        ("/sync/logs/sender/13.log.enc", "<d:collection/>"),
        ("/sync/logs/sender/unknown", ""),
    ] {
        xml.push_str(&format!(
            "<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype>{resource_type}</d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
        ));
    }
    xml.push_str("</d:multistatus>");
    let known = |name: &str| super::bundle::loose_after(name).is_some()
        || super::bundle::Range::parse(name).is_some();
    assert_eq!(parse_files(&collection, xml.as_bytes(), 2, known).unwrap(),
        ["0.log.enc", "bundle-1-9.log.enc"]);
    assert_eq!(parse_files(&collection, xml.as_bytes(), 1, known), Err(Error::Limit));
    assert!(Method::Delete.accepts(404));
    assert!(!Method::Delete.accepts(403));
}

#[derive(Clone, Copy)]
pub enum Method<'a> {
    Get,
    Head,
    Delete,
    Put,
    CreateFile,
    List,
    Probe,
    CreateDirectory,
    Move(&'a [&'a str]),
    MoveReplace(&'a [&'a str]),
}

impl Method<'_> {
    fn verb(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Delete => "DELETE",
            Self::Put | Self::CreateFile => "PUT",
            Self::List | Self::Probe => "PROPFIND",
            Self::CreateDirectory => "MKCOL",
            Self::Move(_) | Self::MoveReplace(_) => "MOVE",
        }
    }

    fn accepts(self, status: u32) -> bool {
        match self {
            Self::Get | Self::Head => status == 200,
            Self::Delete => matches!(status, 200 | 204 | 404),
            Self::Put => matches!(status, 200 | 201 | 204),
            Self::CreateFile => status == 201,
            Self::List | Self::Probe => status == 207,
            Self::CreateDirectory => status == 201,
            Self::Move(_) | Self::MoveReplace(_) => matches!(status, 201 | 204),
        }
    }
}

fn read_response(response: ureq::Response, max: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            eprintln!("WebDAV 读取响应失败：{:?}", error.kind());
            Error::Transport
        })?;
    if bytes.len() > max {
        return Err(Error::Limit);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_successful_direct_head_files_in_the_configured_collection() {
        let ep = Endpoint::parse("https://example.test/dav/My%20Space").unwrap();
        let collection = ep.target(&["heads"], true).unwrap();
        let prefix = collection.path();
        let mut xml = String::from("<d:multistatus xmlns:d='DAV:'>");
        for (href, status, resource) in [
            (format!("{prefix}alpha.head.enc"), 200, ""),
            (
                format!("https://example.test{prefix}beta.head.enc"),
                200,
                "",
            ),
            (format!("{prefix}alpha.head.enc"), 200, ""),
            (format!("https://wrong.test{prefix}other.head.enc"), 200, ""),
            (format!("{prefix}nested/ignored.head.enc"), 200, ""),
            (
                format!("{prefix}collection.head.enc/"),
                200,
                "<d:collection/>",
            ),
            (format!("{prefix}not-readable.head.enc"), 403, ""),
            (format!("{prefix}%2Fignored.head.enc"), 200, ""),
            (format!("{prefix}extra.head.enc?x=1"), 200, ""),
        ] {
            xml.push_str(&format!("<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:resourcetype>{resource}</d:resourcetype></d:prop><d:status>HTTP/1.1 {status} Status</d:status></d:propstat></d:response>"));
        }
        xml.push_str("</d:multistatus>");
        assert_eq!(
            parse_heads(&collection, xml.as_bytes()),
            Ok(vec!["alpha".into(), "beta".into()])
        );
        assert_eq!(
            parse_heads(&collection, b"<multistatus/>"),
            Err(Error::Listing)
        );
        assert_eq!(
            parse_heads(
                &collection,
                b"<!DOCTYPE multistatus><multistatus xmlns='DAV:'/>"
            ),
            Err(Error::Listing)
        );
        assert_eq!(
            parse_heads(&collection, &vec![0; LIST_LIMIT + 1]),
            Err(Error::Limit)
        );
    }

    #[test]
    fn probe_handles_tls_rejection_with_and_without_passphrase() {
        use std::{
            io::{Read, Write},
            net::{Ipv4Addr, TcpListener},
            time::{Duration, Instant},
        };

        for passphrase in [None, Some("test sync passphrase")] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let server = std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(err)
                            if err.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(err) => panic!("WebDAV did not connect: {err}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut header = [0; 5];
                stream.read_exact(&mut header).unwrap();
                assert_eq!(header[0], 22); // TLS 握手，不向夹具发送应用凭据。
                stream.write_all(&[21, 3, 3, 0, 2, 2, 40]).unwrap();
            });
            let endpoint = Endpoint::parse(&format!("https://{address}/dav/")).unwrap();
            assert_eq!(
                endpoint.probe(("fixture", "synthetic password"), passphrase),
                Err(Error::Transport)
            );
            server.join().unwrap();
        }
    }

    #[test]
    fn connection_probe_checks_parent_only_when_keyfile_is_missing() {
        let unexpected = || panic!("must not fall back");
        assert_eq!(super::probe_existing(Ok(()), unexpected), Ok(true));
        assert_eq!(
            super::probe_existing::<()>(Err(Error::Http(403)), unexpected),
            Err(Error::Http(403))
        );
        assert_eq!(
            super::probe_existing::<()>(Err(Error::KeyFile), unexpected),
            Err(Error::KeyFile)
        );
        assert_eq!(
            super::probe_existing::<()>(Err(Error::Http(404)), || Ok(())),
            Ok(false)
        );
        assert_eq!(
            super::probe_existing::<()>(Err(Error::Http(404)), || Err(Error::Http(401))),
            Err(Error::Http(401))
        );
    }

    #[test]
    fn keyfile_initializer_uses_the_concurrent_winners_key() {
        let password = "a shared sync passphrase";
        let (winner, keys) = KeyFile::create(password).unwrap();
        let mut gets = 0;
        let recovered = unlock_with(password, |method, body| match method {
            Method::Get => {
                gets += 1;
                if gets == 1 {
                    Err(Error::Http(404))
                } else {
                    Ok(serde_json::to_vec(&winner).unwrap())
                }
            }
            Method::CreateFile => {
                assert_ne!(body, serde_json::to_vec(&winner).unwrap());
                Err(Error::Http(412))
            }
            _ => unreachable!(),
        })
        .unwrap();
        assert_eq!(gets, 2);
        assert_eq!(recovered.verifier(), keys.verifier());
    }

    #[test]
    fn webdav_namespace_includes_account_endpoint_and_content_key() {
        let a = Endpoint::parse("https://example.test/a").unwrap();
        let b = Endpoint::parse("https://example.test/a/").unwrap();
        let other = Endpoint::parse("https://example.test/b").unwrap();
        let keys = Keys::expand(&[42; 32]).unwrap();
        let rekey = Keys::expand(&[43; 32]).unwrap();
        assert_eq!(
            a.target(&["keyfile.json"], false).unwrap().path(),
            "/a/keyfile.json"
        );
        assert_eq!(
            a.target(&["logs", "device", "0.log.enc"], false)
                .unwrap()
                .path(),
            "/a/logs/device/0.log.enc"
        );
        // 手动移动云端内容后，同一地址、账号和密钥仍使用旧库的本机水位。
        let old_root = keys.dav_namespace("https://example.test/a/", "account");
        let root = a.namespace(&keys, "account");
        assert_eq!(
            root,
            old_root
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        assert_eq!(root, b.namespace(&keys, "account"));
        assert_ne!(root, other.namespace(&keys, "account"));
        assert_ne!(root, a.namespace(&rekey, "account"));
        assert_ne!(root, a.namespace(&keys, "another"));
    }

    #[test]
    fn retry_after_accepts_seconds_and_http_date_with_bounds() {
        let now = SystemTime::from(
            chrono::DateTime::parse_from_rfc2822("Wed, 21 Oct 2015 07:28:00 GMT").unwrap(),
        );
        for (header, seconds) in [
            (Some("17"), 17),
            (Some("Wed, 21 Oct 2015 07:28:20 GMT"), 20),
            (Some("Wed, 21 Oct 2015 07:27:00 GMT"), 1),
            (Some("999999"), 86_400),
            (Some("invalid"), 60),
            (None, 60),
        ] {
            assert_eq!(retry_after(header, now).as_secs(), seconds);
        }
    }

    #[test]
    fn http_status_is_preserved_and_cooldown_blocks_followup_requests() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };

        for status in [404, 429, 503] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line, "GET /dav/item HTTP/1.1\r\n");
                loop {
                    line.clear();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                write!(stream, "HTTP/1.1 {status} Test\r\nRetry-After: 120\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                listener
            });
            let agent = agent_builder(Duration::from_secs(3))
                .try_proxy_from_env(false)
                .build();
            // 只在请求夹具中走 HTTP，生产入口仍拒绝非 HTTPS 地址。
            let first = Endpoint(Url::parse(&format!("http://{address}/dav/")).unwrap());
            let target = first.target(&["item"], false).unwrap();
            let creds = ("fixture", "synthetic");
            let result = first.execute(&agent, Method::Get, &target, creds, &[], 32);
            let listener = server.join().unwrap();
            if status == 404 {
                assert_eq!(result, Err(Error::Http(404)));
                continue;
            }
            assert_eq!(result, Err(Error::Cooldown(status)));
            let second = Endpoint(Url::parse(&format!("http://{address}/other/")).unwrap());
            assert_eq!(
                second.execute(&agent, Method::Get, &second.0, creds, &[], 32),
                Err(Error::Cooldown(status))
            );
            listener.set_nonblocking(true).unwrap();
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            let key = target.origin().ascii_serialization();
            let (until, _) = COOLDOWNS.lock().unwrap().remove(&key).unwrap();
            assert!(until.saturating_duration_since(Instant::now()) > Duration::from_secs(100));
        }
    }

    #[test]
    fn keeps_requests_under_https_root() {
        for url in [
            "http://example.com/",
            "https://a:b@example.com/",
            "https://example.com/?key=a",
            "https://example.com/#foo",
        ] {
            assert!(matches!(Endpoint::parse(url), Err(Error::Endpoint)));
        }
        let dav = Endpoint::parse("https://example.com/dav/team").unwrap();
        for segment in [
            "..",
            "%2f",
            "some/path",
            "some\\path",
            "/root",
            "https://example.org",
            "\r\n",
        ] {
            assert_eq!(dav.target(&[segment], false), Err(Error::Path));
        }
        assert_eq!(
            dav.target(&["objects", "01.chunk"], false)
                .unwrap()
                .as_str(),
            "https://example.com/dav/team/objects/01.chunk"
        );
    }
}
