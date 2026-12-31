use super::*;

pub(super) fn skip_file_change(tx: &Transaction<'_>, change: &Change) -> Result<bool, Error> {
    if !matches!(change.entity.as_str(), "item" | "note" | "top" | "paste") {
        return Ok(false);
    }
    // 旧批次仍按原水位确认。只记文件卡身份，后续独立到达的备注和墓碑也能跳过。
    if change.entity == "item"
        && change.op == "put"
        && matches!(decode(change)?.0, Payload::Item(item) if item.kind == 4)
    {
        records::remember_legacy_file(tx, &change.uid)?;
        return Ok(true);
    }
    Ok(records::is_legacy_file(tx, &change.uid)?)
}

pub(super) fn accept_new_card(
    tx: &Transaction<'_>,
    root: &std::path::Path,
    card: SentCard,
    uid: &str,
    now: i64,
) -> Result<bool, Error> {
    let known = records::has_item_history(tx, uid)?;
    if known {
        return Ok(false);
    }
    let item = Payload::Item(Item {
        kind: card.kind,
        text: card.text,
        ts: now,
        pinned: 0,
        category_uid: None,
        paste_count: if card.rev.is_some() {
            card.paste_count.unwrap_or(0)
        } else {
            0
        },
        files: None,
        source: if card.rev.is_some() && card.content_hash.is_some() {
            card.source.map(|name| Source { name, icon: None })
        } else {
            None
        },
    });
    if item.write(tx, root, &uid, now, &BTreeSet::new(), None)? {
        if let (Some(rev), Some(_)) = (card.rev, card.content_hash) {
            records::set_item_revision(tx, uid, rev)?;
            tx.execute(
                &format!("INSERT OR IGNORE INTO {}(remote_uid, local_uid) VALUES (?1, ?2)", records::identity_table(&tx)?),
                params![card.uid, uid],
            )?;
        }
        return Ok(true);
    }
    Ok(false)
}
