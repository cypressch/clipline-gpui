//! §16 批次封装和接收前的字段判定。

use std::collections::{BTreeMap, BTreeSet};

use clip_store::{db::device_scope::Groups, settings::SyncChunkSize};
use serde::{Deserialize, Serialize, de};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::sync_batch::{valid_device, wire_limit};
use crate::sync_crypto::{Keys, Kind, OVERHEAD};

pub(crate) mod baseline;
pub(crate) mod code_mark;
mod dependencies;
pub(crate) mod field_batch;
pub(crate) mod field_join;
pub(crate) mod initial_image;
pub(crate) mod manual;
pub(crate) mod outgoing;
pub(crate) mod receive;
mod resolve;
pub mod review;
pub(crate) mod source_icon;

const VERSION: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Field {
    #[serde(rename = "asset.body")]
    Asset,
    #[serde(rename = "category.body")]
    Category,
    #[serde(rename = "image.body")]
    Image,
    #[serde(rename = "item.category")]
    ItemCategory,
    #[serde(rename = "item.code_mark")]
    CodeMark,
    #[serde(rename = "item.core")]
    Core,
    #[serde(rename = "item.favorite")]
    Favorite,
    #[serde(rename = "item.source")]
    Source,
    #[serde(rename = "item.source_icon")]
    SourceIcon,
    #[serde(rename = "note.body")]
    Note,
    #[serde(rename = "paste.body")]
    Paste,
    #[serde(rename = "setting.body")]
    Setting,
    #[serde(rename = "top.body")]
    Top,
}

impl Field {
    fn entity(self) -> Entity {
        match self {
            Self::Asset => Entity::Asset,
            Self::Category => Entity::Category,
            Self::Image => Entity::Image,
            Self::ItemCategory | Self::CodeMark | Self::Core | Self::Favorite | Self::Source | Self::SourceIcon => {
                Entity::Item
            }
            Self::Note => Entity::Note,
            Self::Paste => Entity::Paste,
            Self::Setting => Entity::Setting,
            Self::Top => Entity::Top,
        }
    }

    fn allowed(self, groups: Groups, picture: bool) -> bool {
        if self.entity() == Entity::Item && picture && !groups.attachments {
            return false;
        }
        match self {
            Self::Asset | Self::Image => groups.attachments,
            Self::Category | Self::ItemCategory | Self::Note => groups.notes_categories,
            Self::Favorite | Self::Top => groups.pins_favorites,
            Self::Source => groups.source,
            Self::SourceIcon => groups.source && groups.source_icons,
            Self::Setting => groups.settings,
            Self::CodeMark | Self::Core | Self::Paste => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Entity {
    Item,
    Asset,
    Category,
    Image,
    Note,
    Paste,
    Setting,
    Top,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Op {
    Put,
    Del,
    Resolve,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Header {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_digest: Option<String>,
    v: u8,
    pub id: String,
    pub origin_device: String,
    pub origin_seq: i64,
    pub parent: Option<String>,
    pub other_parent: Option<String>,
    pub image_head: Option<String>,
    pub entity: Entity,
    pub uid: String,
    pub op: Op,
    pub rev: i64,
    pub at: i64,
    pub fields_present: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    #[serde(flatten)]
    pub head: Header,
    #[serde(deserialize_with = "unique_fields")]
    pub fields: BTreeMap<Field, Value>,
}

fn unique_fields<'de, D: de::Deserializer<'de>>(
    input: D,
) -> Result<BTreeMap<Field, Value>, D::Error> {
    struct Fields;
    impl<'de> de::Visitor<'de> for Fields {
        type Value = BTreeMap<Field, Value>;

        fn expecting(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            fmt.write_str("a map of distinct field families")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut fields = BTreeMap::new();
            while let Some((name, value)) = map.next_entry()? {
                if fields.insert(name, value).is_some() {
                    return Err(de::Error::custom("duplicate field family"));
                }
            }
            Ok(fields)
        }
    }

    input.deserialize_map(Fields)
}

fn valid_id(id: &str) -> bool {
    let Some((device, seq)) = id.strip_prefix("v2:").and_then(|rest| rest.split_once(':')) else {
        return false;
    };
    valid_device(device)
        && seq
            .parse::<i64>()
            .is_ok_and(|value| value > 0 && seq == value.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Skip {
    ReceiveScope,
    PathFiltered,
    DependencyFiltered,
    Previous,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dependency {
    Ready,
    Filtered,
    Missing,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ReceivePlan {
    pub accepted: Change,
    pub skipped: BTreeMap<Field, Skip>,
}

#[derive(Debug)]
pub(crate) enum Error {
    Invalid,
    MissingDependency,
    Limit,
    Json(serde_json::Error),
    Database(rusqlite::Error),
    Crypto(crate::sync_crypto::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid => f.write_str("invalid field change"),
            Self::MissingDependency => f.write_str("missing field change dependency"),
            Self::Limit => f.write_str("field batch limit exceeded"),
            Self::Json(error) => write!(f, "invalid field JSON ({:?})", error.classify()),
            Self::Database(error) => write!(f, "field database error ({:?})", error.sqlite_error_code()),
            Self::Crypto(error) => write!(f, "field batch verification failed ({error:?})"),
        }
    }
}

impl std::error::Error for Error {}

fn single_value<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    let map = value.as_object()?;
    if map.len() == 1 { map.get(key) } else { None }
}

impl Change {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        let head = &self.head;
        if head.v != VERSION
            || !valid_id(&head.id)
            || head.id != format!("v2:{}:{}", head.origin_device, head.origin_seq)
            || head.uid.is_empty()
            || head.uid.len() > 256
            || head.rev < 0
            || head.at < 0
            || [
                head.parent.as_ref(),
                head.other_parent.as_ref(),
                head.image_head.as_ref(),
            ]
            .into_iter()
            .flatten()
            .any(|id| !valid_id(id) || id == &head.id)
            || (head.op == Op::Del && !head.fields_present.is_empty())
            || head
                .fields_present
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
            || head
                .fields_present
                .iter()
                .any(|field| field.entity() != head.entity)
            || self
                .fields
                .keys()
                .any(|key| head.fields_present.binary_search(key).is_err())
        {
            return Err(Error::Invalid);
        }
        code_mark::validate_header(head)?;
        for (field, value) in &self.fields {
            let valid = match field {
                Field::CodeMark => code_mark::validate_value(head, value),
                Field::Core => {
                    let core = Core::deserialize(value).map_err(Error::Json)?;
                    (0..=3).contains(&core.kind) && core.paste_count >= 0
                }
                Field::ItemCategory => single_value(value, "category_uid").is_some_and(|value| {
                    value.is_null() || value.as_str().is_some_and(|id| !id.is_empty())
                }),
                Field::Favorite => single_value(value, "pinned")
                    .is_some_and(|value| matches!(value.as_u64(), Some(0 | 1))),
                Field::Source => single_value(value, "name").is_some_and(|value| {
                    value.is_null()
                        || value.as_str().is_some_and(|name| {
                            !name.is_empty()
                                && name.chars().count() <= 255
                                && !name
                                    .chars()
                                    .any(|ch| ch.is_control() || ch == '/' || ch == char::from(92))
                        })
                }),
                Field::SourceIcon => single_value(value, "icon")
                    .is_some_and(|value| value.is_null()
                        || value.as_str().is_some_and(|icon| source_icon::decode(icon).is_ok())),
                Field::Setting => crate::sync_settings::parse(&head.uid, &value.to_string()).is_some(),
                _ => receive::enum_name(&head.entity).is_ok_and(|entity|
                    crate::db::sync::incoming::v2::validate_body(&entity, value).is_ok()),
            };
            if !valid {
                return Err(Error::Invalid);
            }
        }
        Ok(())
    }

    /// 分类、来源等侧片段仍须满足其所属卡片的附件依赖。
    pub(crate) fn for_send(
        &self,
        groups: Groups,
        known_picture: bool,
        mut ready: impl FnMut(Field, &Value) -> bool,
    ) -> Result<Self, Error> {
        self.validate()?;
        let picture = self.picture(known_picture);
        let mut outgoing = self.clone();
        outgoing
            .fields
            .retain(|key, value| key.allowed(groups, picture) && ready(*key, value));
        Ok(outgoing)
    }

    fn picture(&self, known_picture: bool) -> bool {
        self.fields
            .get(&Field::Core)
            .map_or(known_picture, |core| core["kind"] == 3)
    }

    /// 外层须先认证批次，再以持久账本和本批先前记录解析依赖。
    pub(crate) fn plan_receive(
        &self,
        groups: Groups,
        known_picture: bool,
        previously_skipped: &BTreeSet<Field>,
        mut dependency: impl FnMut(Field, &Value, &BTreeMap<Field, Value>) -> Dependency,
    ) -> Result<ReceivePlan, Error> {
        self.validate()?;
        let picture = self.picture(known_picture);
        let mut accepted = Change {
            head: self.head.clone(),
            fields: BTreeMap::new(),
        };
        let mut skipped = BTreeMap::new();
        // 核心先于卡片侧片段判定，来源先于图标。
        let order = std::iter::once(&Field::Core).chain(
            self.head
                .fields_present
                .iter()
                .filter(|&&field| field != Field::Core),
        );
        for &field in order {
            if self.head.fields_present.binary_search(&field).is_err() {
                continue;
            }
            let reason = if previously_skipped.contains(&field) {
                Skip::Previous
            } else if !field.allowed(groups, picture) {
                Skip::ReceiveScope
            } else if let Some(value) = self.fields.get(&field) {
                let filtered_core = field != Field::Core
                    && field.entity() == Entity::Item
                    && skipped.contains_key(&Field::Core);
                let filtered_source =
                    field == Field::SourceIcon && skipped.contains_key(&Field::Source);
                if filtered_core || filtered_source {
                    Skip::DependencyFiltered
                } else {
                    match dependency(field, value, &accepted.fields) {
                        Dependency::Ready => {
                            accepted.fields.insert(field, value.clone());
                            continue;
                        }
                        Dependency::Filtered => Skip::DependencyFiltered,
                        Dependency::Missing => return Err(Error::MissingDependency),
                    }
                }
            } else {
                Skip::PathFiltered
            };
            skipped.insert(field, reason);
        }
        Ok(ReceivePlan { accepted, skipped })
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Core {
    pub(crate) kind: i64,
    pub(crate) text: String,
    pub(crate) ts: i64,
    pub(crate) paste_count: i64,
}

/// 字段差异在过滤之前生成；空值和取消收藏也必须能独立同步。
pub(crate) struct ItemState {
    pub core: Core,
    pub category_uid: Option<String>,
    pub pinned: bool,
    pub source: Option<String>,
    pub source_icon: Option<String>,
}

impl ItemState {
    pub(crate) fn changed_fields(&self, previous: Option<&Self>) -> BTreeMap<Field, Value> {
        let mut fields = BTreeMap::new();
        if previous.is_none_or(|old| old.core != self.core) {
            fields.insert(Field::Core, json!(self.core));
        }
        if previous.map(|old| &old.category_uid).unwrap_or(&None) != &self.category_uid {
            fields.insert(
                Field::ItemCategory,
                json!({"category_uid": self.category_uid}),
            );
        }
        if previous.is_some_and(|old| old.pinned) != self.pinned {
            fields.insert(Field::Favorite, json!({"pinned": u8::from(self.pinned)}));
        }
        if previous.map(|old| &old.source).unwrap_or(&None) != &self.source {
            fields.insert(Field::Source, json!({"name": self.source}));
        }
        if previous.map(|old| &old.source_icon).unwrap_or(&None) != &self.source_icon {
            fields.insert(Field::SourceIcon, json!({"icon": self.source_icon}));
        }
        fields
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeBatchV2 {
    v: u8,
    after: i64,
    changes: Vec<Change>,
}

impl ChangeBatchV2 {
    pub(crate) fn new(after: i64, changes: Vec<Change>) -> Result<Self, Error> {
        let batch = Self {
            v: VERSION,
            after,
            changes,
        };
        batch.validate()?;
        Ok(batch)
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        self.validate_at_most(256)
    }

    fn validate_at_most(&self, max_changes: usize) -> Result<(), Error> {
        if self.v != VERSION || self.after < 0 || self.changes.is_empty() {
            return Err(Error::Invalid);
        }
        if self.changes.len() > max_changes || self.after.checked_add(self.changes.len() as i64).is_none() {
            return Err(Error::Limit);
        }
        let mut ids = BTreeSet::new();
        for change in &self.changes {
            change.validate()?;
            if !ids.insert(&change.head.id) {
                return Err(Error::Invalid);
            }
        }
        Ok(())
    }

    fn context(device: &str, after: i64) -> Result<String, Error> {
        if after < 0 || !valid_device(device) {
            return Err(Error::Invalid);
        }
        Ok(format!("clipline/v2/log/{device}/{after}"))
    }

    pub(crate) fn seal(
        &self,
        keys: &Keys,
        device: &str,
        size: SyncChunkSize,
        code_marks: bool,
    ) -> Result<Vec<u8>, Error> {
        self.validate()?;
        if !code_marks { self.check_legacy_wire()?; }
        let context = Self::context(device, self.after)?;
        let bytes = Zeroizing::new(serde_json::to_vec(self).map_err(Error::Json)?);
        if bytes.len() > wire_limit(size) - OVERHEAD {
            return Err(Error::Limit);
        }
        keys.seal(Kind::Manifest, context.as_bytes(), &bytes, wire_limit(size))
            .map_err(Error::Crypto)
    }

    pub(crate) fn open(
        keys: &Keys,
        device: &str,
        after: i64,
        size: SyncChunkSize,
        wire: &[u8],
    ) -> Result<Self, Error> {
        let context = Self::context(device, after)?;
        let bytes = Zeroizing::new(
            keys.open(Kind::Manifest, context.as_bytes(), wire, wire_limit(size))
                .map_err(Error::Crypto)?,
        );
        let batch: Self = serde_json::from_slice(&bytes).map_err(Error::Json)?;
        if batch.after != after {
            return Err(Error::Invalid);
        }
        batch.validate()?;
        Ok(batch)
    }

    // 发端尚未完成按目录和对端的能力确认，连字段清单也不得发送。
    fn check_legacy_wire(&self) -> Result<(), Error> {
        if self.changes.iter().any(|change| change.head.code_digest.is_some()
            || change.head.fields_present.contains(&Field::CodeMark))
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    pub(crate) fn changes(&self) -> &[Change] {
        &self.changes
    }

    pub(crate) fn after(&self) -> i64 {
        self.after
    }

    pub(crate) fn end(&self) -> i64 {
        self.after + self.changes.len() as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(super) fn card(kind: i64) -> Change {
        Change {
            head: Header {
                code_digest: None,
                v: VERSION,
                id: "v2:origin:12".into(),
                origin_device: "origin".into(),
                origin_seq: 12,
                parent: None,
                other_parent: None,
                image_head: None,
                entity: Entity::Item,
                uid: "card".into(),
                op: Op::Put,
                rev: 1,
                at: 1,
                fields_present: vec![
                    Field::ItemCategory,
                    Field::Core,
                    Field::Favorite,
                    Field::Source,
                ],
            },
            fields: BTreeMap::from([
                (
                    Field::Core,
                    json!({"kind": kind, "text": "正文", "ts": 1, "paste_count": 2}),
                ),
                (Field::ItemCategory, json!({"category_uid": "my-category"})),
                (Field::Favorite, json!({"pinned": 1})),
                (Field::Source, json!({"name": "Editor"})),
            ]),
        }
    }

    fn decide(change: &Change, groups: Groups) -> Result<ReceivePlan, Error> {
        change.plan_receive(groups, false, &BTreeSet::new(), |_, _, _| Dependency::Ready)
    }

    #[test]
    fn item_diff_retains_only_changes_and_explicit_clears() {
        let mut item = ItemState {
            core: Core {
                kind: 0,
                text: "text".into(),
                ts: 12,
                paste_count: 2,
            },
            category_uid: None,
            pinned: false,
            source: None,
            source_icon: None,
        };
        assert_eq!(
            item.changed_fields(None)
                .keys()
                .copied()
                .collect::<Vec<_>>(),
            [Field::Core]
        );
        let previous = ItemState {
            core: Core {
                kind: 0,
                text: "text".into(),
                ts: 12,
                paste_count: 2,
            },
            category_uid: Some("category".into()),
            pinned: true,
            source: Some("Editor".into()),
            source_icon: Some("icon".into()),
        };
        let fields = item.changed_fields(Some(&previous));
        assert_eq!(
            fields,
            BTreeMap::from([
                (Field::ItemCategory, json!({"category_uid": null})),
                (Field::Favorite, json!({"pinned": 0})),
                (Field::Source, json!({"name": null})),
                (Field::SourceIcon, json!({"icon": null})),
            ])
        );
        item.core.text = "edited".into();
        assert_eq!(
            item.changed_fields(Some(&previous))[&Field::Core]["text"],
            "edited"
        );
    }

    #[test]
    fn authorized_wire_keeps_manifest_and_applies_scope_before_object_work() {
        let original = card(0);
        let send = Groups {
            notes_categories: false,
            ..Groups::ALL
        };
        let outgoing = original.for_send(send, false, |_, _| true).unwrap();
        assert_eq!(original.head, outgoing.head);
        let batch = ChangeBatchV2::new(9, vec![outgoing]).unwrap();
        let keys = Keys::expand(&[7; 32]).unwrap();
        let size = SyncChunkSize::Mb20;
        let mut wire = batch.seal(&keys, "relay", size, false).unwrap();
        let decoded = ChangeBatchV2::open(&keys, "relay", 9, size, &wire).unwrap();
        let receive = Groups {
            source: false,
            source_icons: false,
            pins_favorites: false,
            ..Groups::ALL
        };
        let plan = decide(&decoded.changes()[0], receive).unwrap();
        assert_eq!(plan.accepted.head, original.head);
        assert_eq!(
            plan.accepted.fields.keys().copied().collect::<Vec<_>>(),
            [Field::Core]
        );
        assert_eq!(plan.skipped[&Field::ItemCategory], Skip::PathFiltered);
        assert_eq!(plan.skipped[&Field::Source], Skip::ReceiveScope);
        assert_eq!(plan.skipped[&Field::Favorite], Skip::ReceiveScope);
        assert!(ChangeBatchV2::open(&keys, "origin", 9, size, &wire).is_err());
        assert!(ChangeBatchV2::open(&keys, "relay", 10, size, &wire).is_err());
        wire[0] ^= 1;
        assert!(ChangeBatchV2::open(&keys, "relay", 9, size, &wire).is_err());
    }

    #[test]
    fn picture_rejection_does_not_resolve_dependencies_or_leave_side_fields() {
        let change = card(3);
        let groups = Groups {
            attachments: false,
            ..Groups::ALL
        };
        let outgoing = change
            .for_send(groups, false, |_, _| panic!("rejected side field"))
            .unwrap();
        assert_eq!(outgoing.head, change.head);
        assert!(outgoing.fields.is_empty());

        let plan = change
            .plan_receive(groups, false, &BTreeSet::new(), |_, _, _| {
                panic!("rejected object")
            })
            .unwrap();
        assert!(plan.accepted.fields.is_empty());
        assert_eq!(plan.skipped.len(), change.head.fields_present.len());
        assert!(
            plan.skipped
                .values()
                .all(|reason| *reason == Skip::ReceiveScope)
        );
    }

    #[test]
    fn filtered_dependency_is_distinct_from_a_real_gap() {
        let mut change = card(0);
        change.fields.remove(&Field::Core);
        let plan = decide(&change, Groups::ALL).unwrap();
        assert_eq!(plan.skipped[&Field::Core], Skip::PathFiltered);
        assert_eq!(plan.skipped[&Field::ItemCategory], Skip::DependencyFiltered);

        change
            .fields
            .insert(Field::Core, card(0).fields.remove(&Field::Core).unwrap());
        let check = |status| {
            change.plan_receive(Groups::ALL, false, &BTreeSet::new(), |field, _, _| {
                if field == Field::ItemCategory {
                    status
                } else {
                    Dependency::Ready
                }
            })
        };
        assert!(matches!(
            check(Dependency::Missing),
            Err(Error::MissingDependency)
        ));
        assert_eq!(
            check(Dependency::Filtered).unwrap().skipped[&Field::ItemCategory],
            Skip::DependencyFiltered
        );
    }

    #[test]
    fn rejects_invalid_manifests_duplicate_members_and_v1_parents() {
        let original = card(0);
        let mut change = original.clone();
        change.head.fields_present.remove(0);
        assert!(ChangeBatchV2::new(0, vec![change]).is_err());
        let mut change = original.clone();
        change.head.fields_present.swap(0, 1);
        assert!(ChangeBatchV2::new(0, vec![change]).is_err());
        let mut change = original.clone();
        change
            .fields
            .insert(Field::Favorite, json!({"pinned": 1, "text": "extra"}));
        assert!(ChangeBatchV2::new(0, vec![change]).is_err());
        let mut change = original.clone();
        change.head.parent = Some("origin:11".into());
        assert!(ChangeBatchV2::new(0, vec![change]).is_err());
        let serialized = serde_json::to_string(&original).unwrap();
        let duplicate = serialized.replace(
            r#""fields":{"#,
            r#""fields":{"item.favorite":{"pinned":0},"#,
        );
        assert_ne!(serialized, duplicate);
        assert!(serde_json::from_str::<Change>(&duplicate).is_err());
    }
}
