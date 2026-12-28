-- Tags an auto tagging rule tests for, next to the tags it assigns (0066). The condition keeps its
-- own list; this relation lets usage be queried and stops a tested tag from being deleted, because
-- tag IDs can be used again.
CREATE TABLE autotagging_tested_tags (
 rule_id INTEGER NOT NULL,
 media_type TEXT NOT NULL,
 tag_id INTEGER NOT NULL,
 PRIMARY KEY(rule_id,tag_id),
 FOREIGN KEY(rule_id,media_type) REFERENCES autotagging_rules(id,media_type) ON DELETE CASCADE,
 FOREIGN KEY(tag_id,media_type) REFERENCES tags(id,media_type) ON DELETE RESTRICT
) STRICT, WITHOUT ROWID;
CREATE INDEX autotagging_tested_tags_tag ON autotagging_tested_tags(tag_id,rule_id);
