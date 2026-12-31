//! 从本机当前业务状态生成紧凑的初始 v2 变更。
use super::{Change, Entity, Field, Groups, Header, Op, VERSION};
use crate::sync_settings::Setting;
use clip_store::{
    db::{sync_records, sync_v2::baseline},
    settings::Settings,
};
use rusqlite::{Connection, Error, Result};
use serde_json::{Value, json};
#[cfg(test)]
use std::{io::Seek as _, path::Path};
use std::{
    collections::{BTreeMap, BTreeSet},
};

/// 初始包按全局发布范围裁剪后的本机快照。
#[cfg(test)]
pub(crate) struct FrozenBaseline {
    outgoing: Vec<Change>,
}

#[cfg(test)]
impl FrozenBaseline {
    pub fn capture(conn: &Connection, root: &Path, settings: &Settings) -> Result<Self> {
        let changes = snapshot(conn, root, settings)?;
        let outgoing = narrow(&changes, Groups::from_publish(&settings.sync))?;
        Ok(Self { outgoing })
    }

    pub fn shared(&self) -> &[Change] {
        &self.outgoing
    }
}

pub(crate) fn narrow(changes: &[Change], groups: Groups) -> Result<Vec<Change>> {
    let pictures: BTreeSet<_> = changes
        .iter()
        .filter(|change| change.picture(false))
        .map(|change| change.head.uid.as_str())
        .collect();
    changes
        .iter()
        .map(|change| {
            let picture = pictures.contains(change.head.uid.as_str());
            change
                .for_send(groups, picture, |field, _| {
                    groups.attachments || !picture || !matches!(field, Field::Note | Field::Top)
                })
                .map_err(|_| Error::InvalidQuery)
        })
        .collect()
}

pub(crate) fn objects(changes: &[Change]) -> Result<BTreeSet<crate::sync_object::ImageObject>> {
    changes
        .iter()
        .filter_map(|change| change.fields.get(&Field::Asset))
        .map(|value| {
            crate::db::sync::incoming::v2::validate_body("asset", value)?
                .ok_or(Error::InvalidQuery)
        })
        .collect()
}

#[cfg(test)]
fn snapshot(conn: &Connection, root: &Path, settings: &Settings) -> Result<Vec<Change>> {
    use rusqlite::{Transaction, TransactionBehavior};
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Deferred)?;
    let result = snapshot_in(&tx, root, settings)?;
    tx.commit()?;
    Ok(result)
}

#[cfg(test)]
fn snapshot_in(
    conn: &Connection,
    root: &Path,
    settings: &Settings,
) -> Result<Vec<Change>> {
    let changes = snapshot_records(conn, settings, false)?;
    for object in objects(&changes)? {
        let mut file = object.open_source(root).map_err(|_| Error::InvalidQuery)?;
        object.verify_format(&mut file).map_err(|_| Error::InvalidQuery)?;
        file.rewind().map_err(|_| Error::InvalidQuery)?;
        object.verify(file).map_err(|_| Error::InvalidQuery)?;
    }
    Ok(changes)
}

// 加入时只比较本机元数据；共享图片由 WebDAV 接收与补取流程验证。
pub(crate) fn snapshot_metadata(conn: &Connection, settings: &Settings) -> Result<Vec<Change>> {
    snapshot_records(conn, settings, true)
}

fn snapshot_records(conn: &Connection, settings: &Settings, joining: bool) -> Result<Vec<Change>> {
    let device = sync_records::local_sync_stream(conn)?;
    let mut changes = Vec::new();
    let mut icons = BTreeSet::new();
    for (uid, asset, icon) in clip_store::db::source_icon::snapshot_rows(conn)? {
        if asset.is_some() && icon.is_none() {
            if joining {
                // 缺失的图标文件不生成清空字段。
                continue;
            }
            return Err(Error::InvalidQuery);
        }
        icons.insert(uid);
    }
    for row in baseline::read(conn)? {
        let entity: Entity =
            serde_json::from_value(json!(row.entity)).map_err(|_| Error::InvalidQuery)?;
        let state: Value = serde_json::from_str(&row.payload).map_err(|_| Error::InvalidQuery)?;
        let mut fields = BTreeMap::new();
        if !row.deleted {
            if entity == Entity::Item {
                fields = super::manual::item_fields(&state, Groups::ALL)?;
                if icons.contains(&row.uid) {
                    fields.insert(Field::SourceIcon, json!({"icon": state["source"]["icon"]}));
                }
            } else {
                let field = match entity {
                    Entity::Asset => Field::Asset,
                    Entity::Category => Field::Category,
                    Entity::Image => Field::Image,
                    Entity::Note => Field::Note,
                    Entity::Top => Field::Top,
                    _ => return Err(Error::InvalidQuery),
                };
                crate::db::sync::incoming::v2::validate_body(row.entity, &state)?;
                fields.insert(field, state);
            }
        }
        let op = if row.deleted { Op::Del } else { Op::Put };
        changes.push(change(
            &device,
            changes.len(),
            entity,
            row.uid,
            row.rev,
            row.at,
            op,
            fields,
        )?);
    }
    for setting in Setting::snapshot(settings) {
        let uid = setting.key().to_owned();
        let value = serde_json::to_value(setting).map_err(|_| Error::InvalidQuery)?;
        changes.push(change(
            &device,
            changes.len(),
            Entity::Setting,
            uid,
            1,
            0,
            Op::Put,
            BTreeMap::from([(Field::Setting, value)]),
        )?);
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_respects_publish_scope_and_keeps_references_for_allowed_fields() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::open_sync_test_db(&dir.path().join("baseline.sqlite")).unwrap();
        let conn = db.connection();
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(1, 1)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let bytes = png.into_inner();
        use sha2::{Digest as _, Sha256};
        let sha: [u8; 32] = Sha256::digest(&bytes).into();
        let sha = sha.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let object = crate::sync_object::ImageObject::new(&sha, bytes.len() as u64, "image/png")
            .unwrap();
        let path = dir.path().join(object.relative_path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        conn.execute(
            "INSERT INTO asset(uid,sha256,kind,rel_path,mime,bytes,created_at,updated_at)
             VALUES('asset',?1,1,'images/x.png','image/png',?2,1,1)",
            rusqlite::params![sha, i64::try_from(object.bytes).unwrap()],
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO item(uid,kind,text,ts,updated_at)
               VALUES('photo',3,'x.png',1,1),('text',0,'hello',1,1);
             INSERT INTO item_image(item_uid,image_uid,updated_at) VALUES('photo','asset',1);",
        )
        .unwrap();
        let mut settings = Settings::default();
        settings.sync.publish_attachments = false;
        let closed = FrozenBaseline::capture(conn, dir.path(), &settings).unwrap();
        assert!(closed.shared().iter().any(|change| change.head.uid == "text"));
        assert!(objects(closed.shared()).unwrap().is_empty());
        let plans = super::super::dependencies::plan_records(conn, closed.shared(), Groups::ALL)
            .unwrap();
        assert!(plans.iter().zip(closed.shared()).all(|(plan, change)|
            change.head.uid == "text" || !plan.accepted.fields.keys().any(|field|
                matches!(field, Field::Asset | Field::Image | Field::Core))));

        settings.sync.publish_attachments = true;
        let open = FrozenBaseline::capture(conn, dir.path(), &settings).unwrap();
        assert_eq!(objects(open.shared()).unwrap(), BTreeSet::from([object]));
        assert!(open.shared().iter().any(|change| change.fields.contains_key(&Field::Image)));
    }

    #[test]
    fn snapshot_reads_cards_even_without_automatic_publication_and_keeps_tombstones() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::open_sync_test_db(&dir.path().join("baseline.sqlite")).unwrap();
        let conn = db.connection();
        conn.execute_batch(
            "INSERT INTO source_app(id,uid,name,first_seen,updated_at)
               VALUES(1,'app','Local app',1,1);
             INSERT INTO item(uid,kind,text,source_app_id,ts,updated_at,deleted_at) VALUES
               ('live',0,'current',1,1,1,NULL),('gone',0,'removed',NULL,1,2,2);
             INSERT INTO item_source_icon(item_uid,icon_uid,updated_at) VALUES('live',NULL,1);",
        )
        .unwrap();
        let settings = Settings::default();
        let baseline = snapshot(conn, dir.path(), &settings).unwrap();
        assert_eq!(baseline, snapshot(conn, dir.path(), &settings).unwrap());
        assert_eq!(baseline[0].head.uid, "gone");
        assert_eq!(baseline[0].head.op, Op::Del);
        assert!(baseline[0].fields.is_empty());
        assert_eq!(baseline[1].fields[&Field::Source], json!({"name":"Local app"}));
        assert_eq!(baseline[1].fields[&Field::SourceIcon], json!({"icon":null}));
        assert_eq!(
            conn.query_row("SELECT count(*) FROM sync_field_change", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

fn change(
    device: &str,
    index: usize,
    entity: Entity,
    uid: String,
    rev: i64,
    at: i64,
    op: Op,
    fields: BTreeMap<Field, Value>,
) -> Result<Change> {
    let seq = i64::try_from(index + 1).map_err(|_| Error::InvalidQuery)?;
    let change = Change {
        head: Header {
            code_digest: None,
            v: VERSION,
            id: format!("v2:{device}:{seq}"),
            origin_device: device.into(),
            origin_seq: seq,
            parent: None,
            other_parent: None,
            image_head: None,
            entity,
            uid,
            op,
            rev,
            at,
            fields_present: fields.keys().copied().collect(),
        },
        fields,
    };
    change.validate().map_err(|_| Error::InvalidQuery)?;
    Ok(change)
}
