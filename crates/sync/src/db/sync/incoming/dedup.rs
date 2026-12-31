use super::*;

pub(super) fn equivalent_change(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<String> {
    tx.query_row(
        "SELECT COALESCE((SELECT same_as FROM sync_card_equivalent WHERE change_id = ?1), ?1)",
        [id],
        |row| row.get(0),
    )
}

pub(super) fn card_uid(tx: &Transaction<'_>, entity: &str, uid: &str) -> Result<String, Error> {
    if !matches!(entity, "item" | "image" | "note" | "top" | "paste") {
        return Ok(uid.to_owned());
    }
    Ok(tx.query_row(
        &format!("SELECT COALESCE((SELECT local_uid FROM {} WHERE remote_uid = ?1), ?1)", records::identity_table(tx)?),
        [uid],
        |r| r.get(0),
    )?)
}

// 用首版全文识别两边各自已有的卡，也能匹配本机随后已经编辑过的版本。
pub(super) fn matching_seed(
    tx: &Transaction<'_>,
    remote: &Change,
    item: &Item,
) -> Result<Option<(String, String)>, Error> {
    Ok(records::matching_item_seed(
        tx,
        item.kind,
        &item.text,
        &remote.uid,
        &remote.origin_device,
    )?)
}

pub(super) fn receive_sent_cards(
    db: &Db,
    peer: &str,
    cards: Vec<SentCard>,
) -> Result<ReceivedCards, Error> {
    use sha2::{Digest, Sha256};
    if !valid_device(peer)
        || cards.is_empty()
        || cards.len() > CARD_SEND_LIMIT
        || cards.iter().map(|c| c.text.len()).sum::<usize>() > CARD_SEND_BYTES
    {
        return Err(Error::Invalid);
    }
    let tx = db.connection().unchecked_transaction()?;
    let now = now_ms();
    let mut received = ReceivedCards::default();
    for card in cards {
        if !valid_device(&card.uid) || !(0..=2).contains(&card.kind) {
            return Err(Error::Invalid);
        }
        // 同一设备的同一版正文重发不重复建卡，也不覆盖接收方的后续编辑。
        let mut hash = Sha256::new();
        hash.update(format!(
            "clipline/direct-card/v1/{peer}/{}/{}/",
            card.uid, card.kind
        ));
        hash.update(card.text.as_bytes());
        let digest = hash.finalize();
        let uid = format!("sent-{digest:x}");
        if let (Some(fingerprint), Some(rev)) = (card.content_hash, card.rev) {
            if rev <= 0
                || rev == i64::MAX
                || card
                    .source
                    .as_ref()
                    .is_some_and(|s| s.chars().count() > 255 || s.contains(['/', '\\', '\0']))
                || card.paste_count.is_some_and(|n| n < 0)
            {
                return Err(Error::Invalid);
            }
            let uid_or_alias = card_uid(&tx, "item", &card.uid)?;
            let local: Option<(i64, i64, String, bool)> =
                records::text_card_revision(&tx, &uid_or_alias)?;
            if let Some((kind, local_rev, text, deleted)) = local {
                if !deleted && rev > local_rev && kind < 3 {
                    if kind == card.kind && text == card.text {
                        records::set_item_revision(&tx, &uid_or_alias, rev)?;
                        received.uids.push(uid_or_alias);
                    } else {
                        received.refresh |= direct_conflict(&tx, &uid_or_alias, &uid, &card, local_rev, now)?;
                    }
                }
                continue;
            }
            // 哈希只缩小查找范围；仍比较正文，避免碰撞或错误指纹认领别的卡。
            let same: Option<String> =
                records::same_live_text_card(&tx, card.kind, fingerprint, &card.text)?;
            if let Some(same) = same {
                let aliased = tx.execute(
                    &format!("INSERT OR IGNORE INTO {}(remote_uid, local_uid) VALUES (?1, ?2)", records::identity_table(&tx)?),
                    params![card.uid, same],
                )? != 0;
                let source = card
                    .source
                    .as_deref()
                    .and_then(|name| Db::source_app_upsert_at(&tx, name, "", false));
                received.refresh |= records::merge_text_card_fields(
                    &tx,
                    &same,
                    source,
                    card.paste_count.unwrap_or(0),
                )? != 0;
                if aliased {
                    received.uids.push(same);
                }
                continue;
            }
        }
        if accept_new_card(&tx, db.root(), card, &uid, now)? {
            received.uids.push(uid);
        }
    }
    tx.commit()?;
    Ok(received)
}
