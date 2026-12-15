-- Same retention boundary as the candidate, including explicit terminal deletion.
CREATE TABLE release_push_receipts (
    request_id TEXT PRIMARY KEY NOT NULL CHECK(length(request_id)=36),
    request_digest TEXT NOT NULL CHECK(length(request_digest)=64 AND request_digest NOT GLOB '*[^0-9a-f]*'),
    candidate_id TEXT NOT NULL UNIQUE REFERENCES rss_candidates(id) ON DELETE CASCADE,
    captured_target_json TEXT NOT NULL CHECK(json_valid(captured_target_json) AND json_type(captured_target_json)='object')
);
CREATE TRIGGER release_push_immutable BEFORE UPDATE ON release_push_receipts
BEGIN
    SELECT RAISE(ABORT,'immutable release push receipt');
END;
