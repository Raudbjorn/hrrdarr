-- Only exhausted transient network failures register an outage. A failed item, a local
-- policy decision or an individual pending delivery is never a provider outage.
INSERT INTO health_checks(scope,check_key,startup,scheduled,compatibility_type) VALUES
 ('tv','notification_status',1,1,'NotificationStatusCheck'),
 ('movies','notification_status',1,1,'NotificationStatusCheck'),
 ('tv','import_list_status',1,1,'ImportListStatusCheck'),
 ('movies','import_list_status',1,1,'ImportListStatusCheck');

-- Only an uninterrupted series of transport failures on the same revision
-- can pause other work. Pre-upgrade retries have no such evidence.
ALTER TABLE notification_deliveries ADD COLUMN outage_revision INTEGER;
ALTER TABLE import_list_runs ADD COLUMN outage_revision INTEGER;

CREATE TABLE notification_outages (
 notification_id TEXT NOT NULL,
 media_type TEXT NOT NULL,
 disabled_until INTEGER NOT NULL CHECK(typeof(disabled_until)='integer' AND disabled_until BETWEEN 1 AND 9007199254740991),
 PRIMARY KEY(notification_id,media_type),
 FOREIGN KEY(notification_id,media_type) REFERENCES notification_scopes(notification_id,media_type) ON DELETE CASCADE
);
CREATE TABLE import_list_outages (
 list_id TEXT PRIMARY KEY NOT NULL,
 media_type TEXT NOT NULL,
 disabled_until INTEGER NOT NULL CHECK(typeof(disabled_until)='integer' AND disabled_until BETWEEN 1 AND 9007199254740991),
 FOREIGN KEY(list_id,media_type) REFERENCES import_lists(id,media_type) ON DELETE CASCADE
);
CREATE TRIGGER clear_notification_outages AFTER UPDATE OF revision ON notifications
WHEN NEW.revision<>OLD.revision BEGIN
 DELETE FROM notification_outages WHERE notification_id=NEW.id;
END;
CREATE TRIGGER clear_import_list_outages AFTER UPDATE OF revision ON import_lists
WHEN NEW.revision<>OLD.revision BEGIN
 DELETE FROM import_list_outages WHERE list_id=NEW.id;
END;
-- Invalidate in the same transaction, retaining earlier pending work. Exhaustion of a
-- health generation must not suppress a recorded external delivery.
CREATE TRIGGER notification_outage_insert AFTER INSERT ON notification_outages BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
  SELECT 1 FROM health_checks WHERE scope=NEW.media_type AND check_key='notification_status' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope=NEW.media_type AND check_key='notification_status' AND generation<9007199254740991;
END;
CREATE TRIGGER notification_outage_delete AFTER DELETE ON notification_outages BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
  SELECT 1 FROM health_checks WHERE scope=OLD.media_type AND check_key='notification_status' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope=OLD.media_type AND check_key='notification_status' AND generation<9007199254740991;
END;
CREATE TRIGGER import_list_outage_insert AFTER INSERT ON import_list_outages BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
  SELECT 1 FROM health_checks WHERE scope=NEW.media_type AND check_key='import_list_status' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope=NEW.media_type AND check_key='import_list_status' AND generation<9007199254740991;
END;
CREATE TRIGGER import_list_outage_delete AFTER DELETE ON import_list_outages BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
  SELECT 1 FROM health_checks WHERE scope=OLD.media_type AND check_key='import_list_status' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope=OLD.media_type AND check_key='import_list_status' AND generation<9007199254740991;
END;
