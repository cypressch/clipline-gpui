//! 独立的代码标记日志，不修改正文目录或水位。
use super::{Endpoint, Error, LogError, Method};
use crate::sync_crypto::{Keys, Kind};
use clip_store::{db, db::code_marks::CodeMark};

pub(super) const ROOT: &str = "code-meta-v1";
pub(super) const LIMIT: usize = 4096;
const STEPS: usize = 8;

fn database<T>(f: impl FnOnce(&mut db::Db) -> rusqlite::Result<T>) -> Result<T, LogError> {
    db::with(f)
        .ok_or(LogError::DbUnavailable)?
        .map_err(LogError::Database)
}

impl Endpoint {
    // 升级期间仅回读旧对象，原游标在逐条事务中推进。
    pub(super) fn import_code_marks(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        root: &str,
        activity: &crate::sync_activity::Round,
        accepts_writer: impl Fn(&str) -> Result<bool, LogError>,
    ) -> Result<bool, LogError> {
        let mut complete = true;
        for sender in self.list_stream_heads(credentials, &[ROOT, "heads"]).map_err(LogError::Dav)? {
            if activity.stop_requested() { return Ok(false); }
            let end = self.code_head(credentials, keys, &sender)?;
            self.pull_code_marks(credentials, keys, root, &sender, activity)?;
            let stream = format!("dav/{root}/{sender}");
            complete &= database(|db| db.code_mark_cursor(&stream))? == end
                && end == self.code_head(credentials, keys, &sender)?
                && accepts_writer(&sender)?;
        }
        Ok(complete && !activity.stop_requested())
    }

    pub(super) fn code_head(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        device: &str,
    ) -> Result<i64, LogError> {
        let file = format!("{device}.head.enc");
        let wire = match self.request_bounded(
            Method::Get,
            &[ROOT, "heads", &file],
            credentials,
            &[],
            LIMIT,
        ) {
            Ok(wire) => wire,
            Err(Error::Http(404)) => return Ok(0),
            Err(err) => return Err(LogError::Dav(err)),
        };
        let context = format!("code-meta/v1/head/{device}");
        let plain = keys
            .open(Kind::Manifest, context.as_bytes(), &wire, LIMIT)
            .map_err(LogError::HeadCrypto)?;
        let seq: i64 = serde_json::from_slice(&plain).map_err(|_| LogError::Head)?;
        if seq <= 0 {
            return Err(LogError::Head);
        }
        Ok(seq)
    }

    fn code_record(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        sender: &str,
        seq: i64,
    ) -> Result<CodeMark, LogError> {
        let wire = self
            .request_bounded(
                Method::Get,
                &[ROOT, "logs", sender, &seq.to_string()],
                credentials,
                &[],
                LIMIT,
            )
            .map_err(LogError::Dav)?;
        open_code_record(keys, sender, seq, &wire)
    }

    fn pull_code_marks(
        &self,
        credentials: (&str, &str),
        keys: &Keys,
        root: &str,
        sender: &str,
        activity: &crate::sync_activity::Round,
    ) -> Result<(), LogError> {
        let stream = format!("dav/{root}/{sender}");
        let head = self.code_head(credentials, keys, sender)?;
        let after = database(|db| db.code_mark_cursor(&stream))?;
        super::code_pull::pull_records(
            keys,
            sender,
            after,
            head,
            STEPS,
            || activity.stop_requested(),
            |seq| self.code_record(credentials, keys, sender, seq),
            || self.list_code_logs(credentials, sender),
            |name| {
                self.request_bounded(
                    Method::Get,
                    &[ROOT, "logs", sender, name],
                    credentials,
                    &[],
                    super::code_bundle::CODE_BUNDLE_MAX_BYTES,
                )
            },
            |seq, mark| {
                if database(|db| db.receive_code_mark(&stream, seq, mark))? {
                    clip_store::hooks::reload_from_disk();
                }
                Ok(())
            },
        )
    }

    pub(super) fn list_code_logs(
        &self,
        credentials: (&str, &str),
        sender: &str,
    ) -> Result<Vec<String>, Error> {
        self.list_files(credentials, &[ROOT, "logs", sender], |name| {
            super::code_bundle::record_seq(name).is_some()
                || super::code_bundle::parse_name(name).is_some()
        })
    }
}

pub(super) fn open_code_record(
    keys: &Keys,
    sender: &str,
    seq: i64,
    wire: &[u8],
) -> Result<CodeMark, LogError> {
    let context = format!("code-meta/v1/log/{sender}/{seq}");
    let plain = keys
        .open(Kind::Manifest, context.as_bytes(), wire, LIMIT)
        .map_err(LogError::HeadCrypto)?;
    let mark: CodeMark = serde_json::from_slice(&plain).map_err(|_| LogError::Head)?;
    if !mark.valid() {
        return Err(LogError::Diverged);
    }
    Ok(mark)
}
