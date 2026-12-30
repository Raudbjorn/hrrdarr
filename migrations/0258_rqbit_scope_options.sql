DROP TRIGGER rqbit_scope_insert;
CREATE TRIGGER rqbit_scope_insert BEFORE INSERT ON provider_scopes
WHEN NEW.implementation='rqbit' AND (NEW.category IN ('.','..') OR NEW.recent_priority NOT IN (0,1) OR NEW.older_priority NOT IN (0,1) OR NEW.initial_state NOT IN ('started','stopped') OR NOT EXISTS(SELECT 1 FROM rqbit_roots WHERE provider_id=NEW.provider_id))
BEGIN SELECT RAISE(ABORT,'invalid rqbit scope'); END;
DROP TRIGGER rqbit_scope_update;
CREATE TRIGGER rqbit_scope_update BEFORE UPDATE ON provider_scopes
WHEN NEW.implementation='rqbit' AND (NEW.category IN ('.','..') OR NEW.recent_priority NOT IN (0,1) OR NEW.older_priority NOT IN (0,1) OR NEW.initial_state NOT IN ('started','stopped') OR NOT EXISTS(SELECT 1 FROM rqbit_roots WHERE provider_id=NEW.provider_id))
BEGIN SELECT RAISE(ABORT,'invalid rqbit scope'); END;
