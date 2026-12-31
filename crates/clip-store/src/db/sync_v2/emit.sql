-- 只写视图作为业务触发器共用的事务入口，不留下中间行。
CREATE TEMP VIEW sync_v2_emit(entity,uid,op,rev,fields) AS
SELECT NULL,NULL,NULL,NULL,NULL WHERE 0;
CREATE TEMP TRIGGER sync_v2_emit_event INSTEAD OF INSERT ON sync_v2_emit
WHEN NEW.op='del' OR NEW.fields<>'{}'
BEGIN
    INSERT INTO sync_field_change(change_id,header)
    SELECT id, json_patch(json_object(
       'v',2,'id',id,'origin_device',device,'origin_seq',n,'parent',
       (SELECT change_id FROM sync_entity_head
        WHERE entity=CASE WHEN NEW.fields -> '$."item.code_mark"' IS NULL THEN NEW.entity ELSE 'item.code_mark' END
          AND uid=CASE WHEN NEW.fields -> '$."item.code_mark"' IS NULL THEN NEW.uid
            ELSE NEW.uid||':'||(NEW.fields -> '$."item.code_mark"' ->> 'digest') END AND NEW.entity<>'paste'),
       'other_parent',NULL,'image_head',NULL,'entity',NEW.entity,'uid',NEW.uid,
       'op',NEW.op,'rev',NEW.rev,'at',CAST(unixepoch('subsec')*1000 AS INTEGER),
       'fields_present',json((SELECT json_group_array(key) FROM
          (SELECT key FROM json_each(NEW.fields) ORDER BY key)))),
       json_object('code_digest', NEW.fields -> '$."item.code_mark"' ->> 'digest'))
    FROM (SELECT 'v2:'||device||':'||n AS id,device,n FROM (
       SELECT device, MAX(
          COALESCE((SELECT seq FROM sqlite_sequence WHERE name='sync_field_change'),0),
          COALESCE((SELECT MAX(json_extract(header,'$.origin_seq')) FROM sync_field_change
                     WHERE json_extract(header,'$.origin_device')=device),0)
       )+1 AS n FROM (SELECT value AS device FROM meta WHERE key='device_id')
    ));

    INSERT INTO sync_field(change_id,family,payload)
    SELECT ch.change_id, f.key, f.value FROM sync_field_change ch,json_each(NEW.fields) f
    WHERE ch.seq=last_insert_rowid();

    INSERT INTO sync_entity_head(entity,uid,change_id)
    SELECT CASE WHEN code_digest IS NULL THEN NEW.entity ELSE 'item.code_mark' END,
           CASE WHEN code_digest IS NULL THEN NEW.uid ELSE NEW.uid||':'||code_digest END,change_id
    FROM (SELECT seq,change_id,header ->> 'code_digest' code_digest FROM sync_field_change)
    WHERE seq=last_insert_rowid() AND NEW.entity<>'paste'
    ON CONFLICT(entity,uid) DO UPDATE SET change_id=excluded.change_id;

    INSERT INTO sync_setting_applied(key,change_id)
    SELECT NEW.uid,change_id FROM sync_field_change
    WHERE seq=last_insert_rowid() AND NEW.entity='setting'
    ON CONFLICT(key) DO UPDATE SET change_id=excluded.change_id;
END;
