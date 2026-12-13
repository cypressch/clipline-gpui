//! 手动媒体持久状态。文件系统操作由平台层执行。

#[cfg(test)]
mod tests;

use rusqlite::{Connection, OptionalExtension, Result, params, params_from_iter, types::Value};

#[derive(Debug, Clone)]
pub struct Key {
    pub device_row: i64,
    pub sha256: String,
    pub chunk_bytes: i64,
    pub transport: String,
    pub direction: String,
    pub offer_id: String,
}

impl Key {
    fn values(&self) -> [Value; 6] {
        [self.device_row.into(), self.sha256.clone().into(), self.chunk_bytes.into(),
         self.transport.clone().into(), self.direction.clone().into(), self.offer_id.clone().into()]
    }
}

const KEY: &str = "(device_row, sha256, chunk_bytes, transport, direction, offer_id)";
const MATCH: &str = "(device_row, sha256, chunk_bytes, transport, direction, offer_id) = (?1,?2,?3,?4,?5,?6)";

pub struct Part<'a> {
    pub relative: &'a str,
    pub sha256: Option<&'a str>,
    pub bytes: i64,
}

pub fn create(conn: &Connection, key: &Key, card_uid: &str, manifest: &[u8], parts: &[Part<'_>]) -> Result<()> {
    create_with_sources(conn, key, card_uid, manifest, parts, &[])
}

pub fn create_with_sources(conn: &Connection, key: &Key, card_uid: &str, manifest: &[u8],
    parts: &[Part<'_>], sources: &[(usize, String)]) -> Result<()> {
    let total = parts.iter().try_fold(0_i64, |sum, part| sum.checked_add(part.bytes))
        .ok_or(rusqlite::Error::InvalidQuery)?;
    let tx = conn.unchecked_transaction()?;
    let now = super::now_ms();
    if tx.query_row("SELECT EXISTS(SELECT 1 FROM manual_media_task
        WHERE device_row=?1 AND transport=?2 AND direction=?3 AND offer_id=?4)",
        params![key.device_row, key.transport, key.direction, key.offer_id], |row| row.get::<_, bool>(0))? {
        return Err(rusqlite::Error::InvalidQuery);
    }
    tx.execute("INSERT INTO manual_media_task
        (device_row,sha256,chunk_bytes,transport,direction,offer_id,card_uid,manifest,total_bytes,state,created_at,updated_at)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'waiting',?10,?10)",
        params_from_iter(key.values().into_iter().chain([card_uid.to_owned().into(), manifest.to_vec().into(), total.into(), now.into()])))?;
    for (idx, part) in parts.iter().enumerate() {
        tx.execute("INSERT INTO manual_media_part
            (device_row,sha256,chunk_bytes,transport,direction,offer_id,idx,rel_path,kind,file_sha256,bytes,updated_at,state)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,'pending')",
            params![key.device_row,key.sha256,key.chunk_bytes,key.transport,key.direction,key.offer_id,
                idx as i64,part.relative,if part.sha256.is_some() {"file"} else {"dir"},part.sha256,part.bytes,now])?;
    }
    for (idx, path) in sources {
        tx.execute(&format!("UPDATE manual_media_part SET source_path=?7 WHERE {MATCH} AND idx=?8"),
            params_from_iter(key.values().into_iter().chain([path.clone().into(), (*idx as i64).into()])))?;
    }
    tx.commit()
}

pub fn source_paths(conn: &Connection, key: &Key) -> Result<Vec<String>> {
    conn.prepare(&format!("SELECT source_path FROM manual_media_part WHERE {MATCH}
        AND source_path IS NOT NULL ORDER BY idx"))?
        .query_map(params_from_iter(key.values()), |row| row.get(0))?.collect()
}

pub struct Parked {
    pub key: Key,
    pub peer: String,
    pub card: String,
    pub title: String,
    pub total: u64,
    pub done: u64,
    pub state: String,
    pub error: Option<String>,
}

pub fn parked(conn: &Connection) -> Result<Vec<Parked>> {
    conn.prepare("SELECT t.device_row,t.sha256,t.chunk_bytes,t.transport,t.direction,t.offer_id,
        COALESCE(d.device_uid,''),t.card_uid,t.total_bytes,t.state,t.error_code,
        COALESCE(MAX(CASE WHEN p.idx=0 THEN p.rel_path END),''),COALESCE(SUM(p.done_bytes),0)
        FROM manual_media_task t LEFT JOIN sync_device d ON d.id=t.device_row AND d.kind='lan'
        LEFT JOIN manual_media_part p USING(device_row,sha256,chunk_bytes,transport,direction,offer_id)
        WHERE t.transport='lan' AND t.state NOT IN ('complete','cancelled','cancelling','declined')
        GROUP BY t.device_row,t.direction,t.offer_id ORDER BY t.created_at")?
        .query_map([], |r| Ok(Parked {
            key: Key {device_row:r.get(0)?,sha256:r.get(1)?,chunk_bytes:r.get(2)?,transport:r.get(3)?,
                direction:r.get(4)?,offer_id:r.get(5)?},
            peer:r.get(6)?,card:r.get(7)?,total:r.get::<_, i64>(8)? as u64,state:r.get(9)?,error:r.get(10)?,
            title:r.get(11)?,done:r.get::<_, i64>(12)? as u64,
        }))?.collect()
}

pub fn manifest(conn: &Connection, key: &Key) -> Result<Option<Vec<u8>>> {
    conn.query_row(&format!("SELECT manifest FROM manual_media_task WHERE {MATCH}"),
        params_from_iter(key.values()), |r| r.get(0)).optional()
}

pub fn watermark(conn: &Connection, key: &Key, idx: i64) -> Result<Option<i64>> {
    conn.query_row(&format!("SELECT done_bytes FROM manual_media_part WHERE {MATCH} AND idx=?7"),
        params_from_iter(key.values().into_iter().chain([idx.into()])), |r| r.get(0)).optional()
}

/// 仅在数据已刷新落盘后调用。旧水位和任务状态共同拦住过期写者。
pub fn advance(conn: &Connection, key: &Key, idx: i64, old: i64, new: i64) -> Result<bool> {
    if new.checked_sub(old).is_none_or(|n| n <= 0 || n > key.chunk_bytes) {
        return Ok(false);
    }
    conn.execute(&format!("UPDATE manual_media_part SET done_bytes=?9,state='staged',updated_at=?10
        WHERE {MATCH} AND idx=?7 AND kind='file' AND state IN ('pending','staged')
        AND done_bytes=?8 AND ?9 <= bytes AND (?9=bytes OR ?9 % chunk_bytes=0)
        AND EXISTS (SELECT 1 FROM manual_media_task WHERE {MATCH} AND state='running')"),
        params_from_iter(key.values().into_iter().chain([idx.into(),old.into(),new.into(),super::now_ms().into()])))
        .map(|n| n == 1)
}

pub fn record_error(conn: &Connection, key: &Key, from: &str, to: &str, error: &str) -> Result<bool> {
    conn.execute(&format!("UPDATE manual_media_task SET state=?8,updated_at=?9,error_code=?10
        WHERE {MATCH} AND state=?7 AND state NOT IN ('complete','cancelling','cancelled','declined')"),
        params_from_iter(key.values().into_iter().chain([
            from.to_owned().into(), to.to_owned().into(), super::now_ms().into(), error.to_owned().into(),
        ]))).map(|n| n == 1)
}

pub fn transition(conn: &Connection, key: &Key, from: &str, to: &str) -> Result<bool> {
    conn.execute(&format!("UPDATE manual_media_task SET state=?8,updated_at=?9
        WHERE {MATCH} AND state=?7 AND state NOT IN ('cancelling','cancelled','complete','declined')
        AND ?8 NOT IN ('cancelling','cancelled')"),
        params_from_iter(key.values().into_iter().chain([from.to_owned().into(),to.to_owned().into(),super::now_ms().into()])))
        .map(|n| n == 1)
}

pub struct Destination {
    pub root: String,
    pub identity: Vec<u8>,
    pub staging: String,
    pub staging_identity: Vec<u8>,
}

pub fn accept(conn: &Connection, key: &Key, dest: &Destination) -> Result<bool> {
    conn.execute(&format!("UPDATE manual_media_task SET dest_root=?7,dest_identity=?8,
        staging_name=?9,staging_identity=?10,state='accepted',updated_at=?11
        WHERE {MATCH} AND direction='receive' AND state='waiting'"),
        params![key.device_row,key.sha256,key.chunk_bytes,key.transport,key.direction,key.offer_id,
            dest.root,dest.identity,dest.staging,dest.staging_identity,super::now_ms()]).map(|n| n == 1)
}

/// 调用方完成整文件摘要校验后置位。
pub fn verify_part(conn: &Connection, key: &Key, idx: i64) -> Result<bool> {
    conn.execute(&format!("UPDATE manual_media_part SET state='verified',updated_at=?8
        WHERE {MATCH} AND idx=?7 AND state IN ('pending','staged') AND done_bytes=bytes
        AND EXISTS (SELECT 1 FROM manual_media_task WHERE {MATCH} AND state='verifying')"),
        params_from_iter(key.values().into_iter().chain([idx.into(),super::now_ms().into()])))
        .map(|n| n == 1)
}

/// 原子移动前记录创建时的顶层目标名及源文件身份。竞态改名也必须先更新意图。
pub fn publish_intent(conn: &Connection, key: &Key, idx: i64, name: &str, identity: &[u8]) -> Result<bool> {
    conn.execute(&format!("UPDATE manual_media_part SET final_rel=?8,publish_identity=?9,
        state='publish_intent',updated_at=?10 WHERE {MATCH} AND idx=?7 AND instr(rel_path,'/')=0
        AND (state IN ('verified','publish_intent') OR (kind='dir' AND state='pending')) AND done_bytes=bytes
        AND EXISTS (SELECT 1 FROM manual_media_task WHERE {MATCH} AND state='publishing')"),
        params![key.device_row,key.sha256,key.chunk_bytes,key.transport,key.direction,key.offer_id,
            idx,name,identity,super::now_ms()]).map(|n| n == 1)
}

/// 仅在原子发布成功或已按文件身份认领后确认。
pub fn mark_published(conn: &Connection, key: &Key, idx: i64) -> Result<bool> {
    conn.execute(&format!("UPDATE manual_media_part SET state='published',updated_at=?8
        WHERE {MATCH} AND idx=?7 AND state='publish_intent'
        AND EXISTS (SELECT 1 FROM manual_media_task WHERE {MATCH} AND state='publishing')"),
        params_from_iter(key.values().into_iter().chain([idx.into(),super::now_ms().into()])))
        .map(|n| n == 1)
}

/// 已有身份优先于内容匹配。同一 UID 的存活卡比别名更直接。
pub fn linked_identity(conn: &Connection, key: &Key) -> Result<Option<i64>> {
    conn.query_row(&format!("SELECT COALESCE(
        (SELECT id FROM item WHERE uid=task.card_uid AND deleted_at IS NULL),
        (SELECT item.id FROM sync_card_alias AS alias JOIN item ON item.uid=alias.local_uid
         WHERE alias.remote_uid=task.card_uid AND item.deleted_at IS NULL))
        FROM manual_media_task AS task WHERE {MATCH}"), params_from_iter(key.values()), |row| row.get(0))
}

/// 清单 SHA-256 随任务持久化，同内容来自不同设备或不同投递也可复用。
pub fn matching_file(conn: &Connection, key: &Key) -> Result<Option<i64>> {
    conn.query_row("SELECT item.id FROM manual_media_task AS prior
        JOIN item ON item.id=prior.local_card_id
        WHERE prior.sha256=?1 AND prior.direction='receive' AND prior.state='complete'
            AND item.kind=4 AND item.deleted_at IS NULL
        ORDER BY prior.updated_at DESC, item.id DESC LIMIT 1",
        [&key.sha256], |row| row.get(0)).optional()
}

/// 与资源登记使用同一内容身份，只复用仍在引用该资源的图片卡。
pub fn matching_image(conn: &Connection, sha: &str, width: u32) -> Result<Option<i64>> {
    conn.query_row("SELECT item.id FROM asset
        JOIN item_image ON item_image.image_uid=asset.uid
        JOIN item ON item.uid=item_image.item_uid
        WHERE asset.sha256=?1 AND asset.kind=1 AND asset.width=?2 AND asset.deleted_at IS NULL
            AND item.kind=3 AND item.deleted_at IS NULL AND item_image.deleted_at IS NULL
        ORDER BY item.id DESC LIMIT 1", params![sha, width], |row| row.get(0)).optional()
}

/// 调用方在同一事务内复用或写入本地卡片。任何一步失败均回滚。
pub fn finish_and_link(
    conn: &Connection,
    key: &Key,
    card: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<i64>,
) -> Result<i64> {
    let tx = conn.unchecked_transaction()?;
    let before: i64 = tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM sync_change", [], |row| row.get(0))?;
    let id = card(&tx)?;
    let changed = tx.execute(&format!("UPDATE manual_media_task SET local_card_id=?7,state='complete',updated_at=?8
        WHERE {MATCH} AND direction='receive' AND state='publishing' AND local_card_id IS NULL
        AND EXISTS (SELECT 1 FROM item WHERE id=?7 AND deleted_at IS NULL)
        AND NOT EXISTS (SELECT 1 FROM manual_media_part WHERE {MATCH}
            AND (done_bytes<>bytes OR (instr(rel_path,'/')=0 AND state<>'published')
                OR (instr(rel_path,'/')>0 AND state<>'verified')))"),
        params_from_iter(key.values().into_iter().chain([id.into(),super::now_ms().into()])))?;
    if changed != 1 {
        return Err(rusqlite::Error::InvalidQuery);
    }
    suppress_new_card_changes(&tx, id, before)?;
    tx.commit()?;
    Ok(id)
}

fn suppress_new_card_changes(tx: &rusqlite::Transaction<'_>, id: i64, before: i64) -> Result<()> {
    // 只处理本次事务生成的日志。复用卡原有的历史和普通卡的待同步资源都保留。
    tx.execute("DELETE FROM sync_change WHERE seq>?1 AND uid=(SELECT uid FROM item WHERE id=?2)
        AND entity IN ('item','image','file','note','top')", params![before, id])?;
    tx.execute("DELETE FROM sync_change WHERE seq>?1 AND entity='asset'
        AND EXISTS (SELECT 1 FROM item JOIN item_image ON item.uid=item_image.item_uid
            WHERE item.id=?2 AND sync_change.uid IN (item_image.image_uid,item_image.thumb_uid))
        AND NOT EXISTS (SELECT 1 FROM item_image JOIN item ON item.uid=item_image.item_uid
            WHERE item.id<>?2 AND item.deleted_at IS NULL AND item_image.deleted_at IS NULL
                AND sync_change.uid IN (item_image.image_uid,item_image.thumb_uid))",
        params![before, id])?;
    Ok(())
}

pub fn start_cancel(conn: &Connection, key: &Key) -> Result<bool> {
    conn.execute(&format!("UPDATE manual_media_task SET state='cancelling',updated_at=?7
        WHERE {MATCH} AND local_card_id IS NULL AND state NOT IN ('complete','declined','cancelled')"),
        params_from_iter(key.values().into_iter().chain([super::now_ms().into()]))) .map(|n| n == 1)
}

pub fn cleanup_tasks(conn: &Connection, state: &str) -> Result<Vec<Key>> {
    conn.prepare(&format!("SELECT {} FROM manual_media_task WHERE state=?1 AND (?1<>'complete' OR staging_name IS NOT NULL)", KEY.trim_matches(['(',')'])))?
        .query_map([state], |r| Ok(Key {device_row:r.get(0)?,sha256:r.get(1)?,chunk_bytes:r.get(2)?,
            transport:r.get(3)?,direction:r.get(4)?,offer_id:r.get(5)?}))?.collect()
}

/// 界面只有 (设备行, 方向, 投递标识)：据此找回完整键。
pub fn key_for(conn: &Connection, device_row: i64, direction: &str, offer_id: &str) -> Result<Option<Key>> {
    conn.query_row("SELECT sha256,chunk_bytes,transport,direction,offer_id FROM manual_media_task
        WHERE device_row=?1 AND transport='lan' AND direction=?2 AND offer_id=?3",
        params![device_row, direction, offer_id], |r| Ok(Key { device_row, sha256: r.get(0)?,
            chunk_bytes: r.get(1)?, transport: r.get(2)?, direction: r.get(3)?, offer_id: r.get(4)? })).optional()
}

/// 从列表撤走一条终态记录：只抽任务与条目行，卡片与已发布文件都不动。
///
/// 界面按钮只是入口，这里再核一次「只能终态」，别让传输中的行被撤掉。
pub fn dismiss_finished(conn: &Connection, device_row: i64, direction: &str, offer_id: &str) -> Result<bool> {
    const LIVE: &str = "device_row=?1 AND transport='lan' AND direction=?2 AND offer_id=?3";
    const DONE: &str = "device_row=?1 AND transport='lan' AND direction=?2 AND offer_id=?3 AND state IN ('complete','failed')";
    let tx = conn.unchecked_transaction()?;
    tx.execute(&format!("DELETE FROM manual_media_part WHERE {LIVE} AND EXISTS
        (SELECT 1 FROM manual_media_task WHERE {DONE})"), params![device_row, direction, offer_id])?;
    let removed = tx.execute(&format!("DELETE FROM manual_media_task WHERE {DONE}"),
        params![device_row, direction, offer_id])?;
    tx.commit()?;
    Ok(removed == 1)
}

pub fn state(conn: &Connection, key: &Key) -> Result<Option<String>> {
    conn.query_row(&format!("SELECT state FROM manual_media_task WHERE {MATCH}"),
        params_from_iter(key.values()), |r| r.get(0)).optional()
}

pub fn part_state(conn: &Connection, key: &Key, idx: i64) -> Result<(String, Option<Published>)> {
    conn.query_row(&format!("SELECT state,final_rel,publish_identity FROM manual_media_part WHERE {MATCH} AND idx=?7"),
        params_from_iter(key.values().into_iter().chain([idx.into()])), |r| {
            let name: Option<String> = r.get(1)?;
            Ok((r.get(0)?, if let Some(name) = name { Some(Published { name, identity:r.get(2)? }) } else { None }))
        })
}

pub fn destination(conn: &Connection, key: &Key) -> Result<Option<Destination>> {
    conn.query_row(&format!("SELECT dest_root,dest_identity,staging_name,staging_identity
        FROM manual_media_task WHERE {MATCH} AND staging_name IS NOT NULL"),
        params_from_iter(key.values()), |r| Ok(Destination {root:r.get(0)?,identity:r.get(1)?,
            staging:r.get(2)?,staging_identity:r.get(3)?})).optional()
}

pub fn clear_completed_staging(conn: &Connection, key: &Key) -> Result<()> {
    conn.execute(&format!("UPDATE manual_media_task SET staging_name=NULL,staging_identity=NULL
        WHERE {MATCH} AND state='complete'"), params_from_iter(key.values()))?;
    Ok(())
}

pub struct Published {
    pub name: String,
    pub identity: Vec<u8>,
}

pub fn published_roots(conn: &Connection, key: &Key) -> Result<Vec<Published>> {
    conn.prepare(&format!("SELECT final_rel,publish_identity FROM manual_media_part WHERE {MATCH}
        AND state='published' AND instr(rel_path,'/')=0 ORDER BY idx"))?
        .query_map(params_from_iter(key.values()), |r| Ok(Published {name:r.get(0)?,identity:r.get(1)?}))?.collect()
}

pub fn cancel_publications(conn: &Connection, key: &Key) -> Result<Vec<Published>> {
    conn.prepare(&format!("SELECT final_rel,publish_identity FROM manual_media_part WHERE {MATCH}
        AND state IN ('publish_intent','published') AND instr(rel_path,'/')=0"))?
        .query_map(params_from_iter(key.values()), |r| Ok(Published {name:r.get(0)?,identity:r.get(1)?}))?.collect()
}

/// 仅在平台层撤回成功后提交，主库禁用外键时也不会留下子记录。
pub fn finish_cancel(conn: &Connection, key: &Key) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(&format!("DELETE FROM manual_media_part WHERE {MATCH} AND EXISTS
        (SELECT 1 FROM manual_media_task WHERE {MATCH} AND state='cancelling')"), params_from_iter(key.values()))?;
    tx.execute(&format!("DELETE FROM manual_media_task WHERE {MATCH} AND state='cancelling'"), params_from_iter(key.values()))?;
    tx.commit()
}

pub(super) fn recover(conn: &Connection) -> Result<()> {
    conn.execute("UPDATE manual_media_task SET state='interrupted',updated_at=?1 WHERE state='running'",
        [super::now_ms()])?;
    Ok(())
}
