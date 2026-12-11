use super::*;

// 首张图的引用可与卡片分批到达。等原图入库后再关联，原始两条日志照常保留。
pub(super) fn merge_imported_picture(
    tx: &Transaction<'_>,
    uid: &str,
    local_device: &str,
    now: i64,
) -> rusqlite::Result<()> {
    let imported = records::imported_picture(tx, uid, local_device)?;
    let Some(records::ImportedPicture {
        card,
        link: pic,
        origin,
        paste_count,
        sha,
    }) = imported
    else {
        return Ok(());
    };
    let Some((local_uid, local_card, local_pic)) =
        records::matching_picture(tx, &sha, local_device, &origin)?
    else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO sync_card_alias(remote_uid, local_uid) VALUES (?1, ?2)",
        params![uid, local_uid],
    )?;
    tx.execute(
        "INSERT INTO sync_card_equivalent(change_id, same_as) VALUES (?1, ?2), (?3, ?4)",
        params![card, local_card, pic, local_pic],
    )?;
    records::merge_picture_card_fields(tx, &local_uid, paste_count, uid)?;
    release_image_refs(tx, uid, now)?;
    records::remove_picture_link(tx, uid)?;
    records::retire_merged_picture(tx, uid, now)?;
    Ok(())
}

pub(in crate::db::sync) fn recover_imported_pictures(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let local_device: Option<String> = records::journal_device(tx)?;
    let Some(local_device) = local_device else {
        return Ok(());
    };
    let uids = records::duplicate_picture_uids(tx)?;
    let now = now_ms();
    for uid in uids {
        merge_imported_picture(tx, &uid, &local_device, now)?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Asset {
    pub(super) kind: i64,
    pub(super) sha256: String,
    pub(super) mime: String,
    pub(super) width: i64,
    pub(super) height: i64,
    pub(super) bytes: u64,
    pub(super) codec: String,
}

impl Asset {
    pub(super) fn object(&self) -> Result<ImageObject, Error> {
        ImageObject::new(&self.sha256, self.bytes, &self.mime).ok_or(Error::Invalid)
    }

    pub(super) fn write(
        &self,
        tx: &Transaction<'_>,
        uid: &str,
        path: &str,
        now: i64,
    ) -> Result<bool, Error> {
        let count = records::put_picture_asset(
            tx,
            uid,
            records::PictureAsset {
                sha256: &self.sha256,
                kind: self.kind,
                path,
                mime: &self.mime,
                width: self.width,
                height: self.height,
                bytes: self.bytes as i64,
                codec: &self.codec,
            },
            now,
        )?;
        if count == 0 {
            return Err(Error::Invalid);
        }
        Ok(true)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Image {
    pub(super) image_uid: String,
    pub(super) thumb_uid: Option<String>,
}

pub(crate) fn image_object(change: &Change) -> Result<Option<ImageObject>, Error> {
    if change.entity != "asset" || change.op != "put" {
        return Ok(None);
    }
    match decode(change)?.0 {
        Payload::Asset(asset) => asset.object().map(Some),
        _ => unreachable!(),
    }
}

pub(super) fn has_image_conflict(tx: &Transaction<'_>, uid: &str) -> rusqlite::Result<bool> {
    tx.query_row("SELECT EXISTS(SELECT 1 FROM sync_conflict WHERE entity = 'image' AND uid = ?1 AND resolved_at IS NULL)", [uid], |r| r.get(0))
}

pub(super) fn image_head(tx: &Transaction<'_>, uid: &str) -> rusqlite::Result<Option<String>> {
    let filter = head_filter("image", "?1");
    tx.query_row(&format!("SELECT change_id FROM sync_change AS ch WHERE entity = 'image' AND {filter} ORDER BY seq DESC LIMIT 1"), [uid], |r| r.get(0)).optional()
}

pub(super) fn resolution_image(
    tx: &Transaction<'_>,
    root: &std::path::Path,
    change: &Change,
    payload: &Payload,
    resolution: Option<&Resolution>,
) -> Result<Option<Image>, Error> {
    let Some(merge) = resolution else {
        return Ok(None);
    };
    if let Payload::Image(image) = payload {
        verify_image_refs(tx, root, image)?;
    }
    let Some(head) = &merge.image_head else {
        return Ok(None);
    };
    if change.op == "del" {
        return Ok(None);
    }
    // 只沿已确认的引用分支找图片；反复删除、恢复可以产生连续墓碑。
    let uid = card_uid(tx, "image", &change.uid)?;
    let streams = card_streams("?2");
    let value: String = tx.query_row(
        &format!("WITH RECURSIVE chain AS (
            SELECT seq, op, parent_change_id, payload FROM sync_change WHERE change_id = ?1 AND entity = 'image' AND uid IN ({streams})
            UNION ALL
            SELECT src.seq, src.op, src.parent_change_id, src.payload FROM chain
            JOIN sync_change src ON src.change_id = chain.parent_change_id
             AND src.entity = 'image' AND src.uid IN ({streams}) AND src.seq < chain.seq WHERE chain.op = 'del'
         ) SELECT COALESCE(payload ->> '$.value', payload) FROM chain WHERE op = 'put' LIMIT 1"),
        params![equivalent_change(tx, head)?, uid], |r| r.get(0),
    ).optional()?.ok_or(Error::MissingDependency)?;
    let Payload::Image(image) = Payload::parse("image", "put", &value)? else {
        unreachable!()
    };
    verify_image_refs(tx, root, &image)?;
    Ok(Some(image))
}

pub(super) fn verify_image_refs(
    tx: &Transaction<'_>,
    root: &std::path::Path,
    image: &Image,
) -> Result<(), Error> {
    for (uid, kind) in [
        (Some(image.image_uid.as_str()), 1),
        (image.thumb_uid.as_deref(), 2),
    ] {
        let Some(uid) = uid else { continue };
        let (sha, bytes, mime, path): (String, i64, String, String) =
            records::picture_asset(tx, uid, kind)?.ok_or(Error::MissingDependency)?;
        let bytes = u64::try_from(bytes).map_err(|_| Error::Invalid)?;
        let object = ImageObject::new(&sha, bytes, &mime).ok_or(Error::Invalid)?;
        verify_image_file(&object, &root.join(path))?;
    }
    Ok(())
}

pub(super) fn verify_image_file(object: &ImageObject, path: &std::path::Path) -> Result<(), Error> {
    let mut file = std::fs::File::open(path).map_err(|_| Error::MissingDependency)?;
    object
        .verify_format(&mut file)
        .map_err(|_| Error::MissingDependency)?;
    std::io::Seek::rewind(&mut file).map_err(|_| Error::MissingDependency)?;
    object.verify(file).map_err(|_| Error::MissingDependency)
}

pub(super) fn release_image_refs(
    tx: &Transaction<'_>,
    uid: &str,
    now: i64,
) -> rusqlite::Result<()> {
    records::release_picture_references(tx, uid, now)?;
    Ok(())
}

pub(super) fn update_image_refs(
    tx: &Transaction<'_>,
    uid: &str,
    image: Option<&Image>,
    now: i64,
) -> Result<(), Error> {
    release_image_refs(tx, uid, now)?;
    if let Some(image) = image {
        for (id, kind) in [
            (Some(image.image_uid.as_str()), 1),
            (image.thumb_uid.as_deref(), 2),
        ] {
            if let Some(id) = id
                && records::retain_picture_reference(tx, id, kind, now)? != 1
            {
                return Err(Error::MissingDependency);
            }
        }
    }
    Ok(())
}
