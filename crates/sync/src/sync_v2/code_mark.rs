//! 新字段的严格解码。标识按卡片与原文摘要建立独立的版本链。
use super::{Entity, Error, Field, Header, Op};
use clip_store::db::code_marks::CodeChoice;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload<'a> {
    digest: &'a str,
    mode: &'a str,
    language: Option<&'a str>,
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn validate_header(head: &Header) -> Result<(), Error> {
    match head.code_digest.as_deref() {
        Some(digest)
            if head.entity == Entity::Item
                && head.op != Op::Del
                && head.fields_present == [Field::CodeMark]
                && head.image_head.is_none()
                && valid_digest(digest) =>
        {
            Ok(())
        }
        None if !head.fields_present.contains(&Field::CodeMark) => Ok(()),
        _ => Err(Error::Invalid),
    }
}

pub(super) fn validate_value(head: &Header, value: &Value) -> bool {
    choice(head, value).is_some()
}

pub(crate) fn choice(head: &Header, value: &Value) -> Option<Option<CodeChoice>> {
    let payload = Payload::deserialize(value).ok()?;
    if head.code_digest.as_deref() != Some(payload.digest) {
        return None;
    }
    match (payload.mode, payload.language) {
        ("auto", None) => Some(None),
        ("text", None) => Some(Some(CodeChoice::Text)),
        ("code", None) => Some(Some(CodeChoice::Code(None))),
        ("code", Some(language))
            if !language.is_empty()
                && language.len() <= 48
                && language
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_') =>
        {
            Some(Some(CodeChoice::Code(Some(language.to_owned()))))
        }
        _ => None,
    }
}

/// CLT2 的游标仍按连续本机序号推进。占位记录与原事件使用不同 ID。
pub(super) fn legacy_placeholder(mut change: super::Change) -> super::Change {
    let hash = clip_store::db::asset::sha256_hex(change.head.id.as_bytes());
    let origin = format!("skip-{hash}");
    change.head.id = format!("v2:{origin}:1");
    change.head.origin_device = origin;
    change.head.origin_seq = 1;
    change.head.parent = None;
    change.head.other_parent = None;
    change.head.code_digest = None;
    change.head.entity = Entity::Paste;
    change.head.op = Op::Put;
    change.head.fields_present.clear();
    change.fields.clear();
    change
}
