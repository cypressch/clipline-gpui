CREATE TEMP TABLE source_icon_reset(id INTEGER PRIMARY KEY);

CREATE TEMP TRIGGER source_icon_ref_insert AFTER INSERT ON main.item_source_icon
BEGIN
  UPDATE asset SET ref_count=ref_count+1 WHERE uid=NEW.icon_uid;
END;
CREATE TEMP TRIGGER source_icon_ref_update AFTER UPDATE OF icon_uid ON main.item_source_icon
WHEN OLD.icon_uid IS NOT NEW.icon_uid
BEGIN
  UPDATE asset SET ref_count=MAX(0,ref_count-1) WHERE uid=OLD.icon_uid;
  UPDATE asset SET ref_count=ref_count+1 WHERE uid=NEW.icon_uid;
END;
CREATE TEMP TRIGGER source_icon_ref_delete AFTER DELETE ON main.item_source_icon
BEGIN
  UPDATE asset SET ref_count=MAX(0,ref_count-1) WHERE uid=OLD.icon_uid;
END;

-- 整卡来源变更和删除由 item 的触发器记录，只回收旧卡片独有引用。
CREATE TEMP TRIGGER source_icon_reset_on_item AFTER UPDATE OF source_app_id,deleted_at ON main.item
WHEN OLD.source_app_id IS NOT NEW.source_app_id OR NEW.deleted_at IS NOT NULL
BEGIN
  INSERT INTO source_icon_reset(id) VALUES(1);
  DELETE FROM item_source_icon WHERE item_uid=OLD.uid;
  DELETE FROM source_icon_reset WHERE id=1;
END;
CREATE TEMP TRIGGER source_icon_reset_on_delete AFTER DELETE ON main.item
BEGIN
  INSERT INTO source_icon_reset(id) VALUES(1);
  DELETE FROM item_source_icon WHERE item_uid=OLD.uid;
  DELETE FROM source_icon_reset WHERE id=1;
END;
