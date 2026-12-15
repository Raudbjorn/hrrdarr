-- Directory generations supplement, not replace, the device/inode fences in 0008 and 0057.
-- Compare individual facts so field ordering and whitespace do not change authority. Never
-- backfill an old intent from whatever directory currently occupies its path.
CREATE TRIGGER import_quarantine_generation BEFORE UPDATE OF stage_json ON import_journal
WHEN json_type(OLD.stage_json,'$.quarantine') IS 'object' AND (
 json_type(NEW.stage_json,'$.quarantine_generation') IS NOT json_type(OLD.stage_json,'$.quarantine_generation')
 OR json_extract(NEW.stage_json,'$.quarantine_generation.created.secs_since_epoch','$.quarantine_generation.created.nanos_since_epoch','$.quarantine_generation.inode_version')
 IS NOT json_extract(OLD.stage_json,'$.quarantine_generation.created.secs_since_epoch','$.quarantine_generation.created.nanos_since_epoch','$.quarantine_generation.inode_version'))
BEGIN SELECT RAISE(ABORT,'quarantine generation is immutable'); END;

CREATE TRIGGER scan_cleanup_generations BEFORE UPDATE OF cleanup_json ON downloaded_scan_commands
WHEN OLD.cleanup_json IS NOT NULL AND (
 json_type(NEW.cleanup_json,'$.root_identity.generation') IS NOT json_type(OLD.cleanup_json,'$.root_identity.generation')
 OR json_type(NEW.cleanup_json,'$.parent_identity.generation') IS NOT json_type(OLD.cleanup_json,'$.parent_identity.generation')
 OR json_extract(NEW.cleanup_json,
    '$.root_identity.generation.created.secs_since_epoch','$.root_identity.generation.created.nanos_since_epoch','$.root_identity.generation.inode_version',
    '$.parent_identity.generation.created.secs_since_epoch','$.parent_identity.generation.created.nanos_since_epoch','$.parent_identity.generation.inode_version')
 IS NOT json_extract(OLD.cleanup_json,
    '$.root_identity.generation.created.secs_since_epoch','$.root_identity.generation.created.nanos_since_epoch','$.root_identity.generation.inode_version',
    '$.parent_identity.generation.created.secs_since_epoch','$.parent_identity.generation.created.nanos_since_epoch','$.parent_identity.generation.inode_version'))
BEGIN SELECT RAISE(ABORT,'scan cleanup generation is immutable'); END;
