-- Preserve the exact privacy policy of every pre-0116 provider.
CREATE TABLE tribler_settings (
 provider_id TEXT PRIMARY KEY NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
 anonymity_level INTEGER NOT NULL CHECK(typeof(anonymity_level)='integer' AND anonymity_level BETWEEN 0 AND 2147483647),
 safe_seeding INTEGER NOT NULL CHECK(typeof(safe_seeding)='integer' AND safe_seeding IN (0,1)),
 directory TEXT CHECK(directory IS NULL OR (typeof(directory)='text' AND length(CAST(directory AS BLOB)) BETWEEN 2 AND 1024
 AND instr(directory,char(0))=0 AND substr(directory,1,1)='/' AND substr(directory,-1)!='/' AND instr(directory,'//')=0
 AND instr(directory||'/','/../')=0 AND instr(directory||'/','/./')=0 AND instr(directory,char(92))=0))
) WITHOUT ROWID;
CREATE TRIGGER tribler_settings_owner BEFORE INSERT ON tribler_settings
WHEN NOT EXISTS(SELECT 1 FROM providers WHERE id=NEW.provider_id AND implementation='tribler')
BEGIN SELECT RAISE(ABORT,'invalid Tribler settings owner'); END;
CREATE TRIGGER tribler_settings_owner_update BEFORE UPDATE OF provider_id ON tribler_settings
WHEN NEW.provider_id<>OLD.provider_id
BEGIN SELECT RAISE(ABORT,'immutable Tribler settings owner'); END;
INSERT INTO tribler_settings(provider_id,anonymity_level,safe_seeding)
SELECT id,1,1 FROM providers WHERE implementation='tribler';
