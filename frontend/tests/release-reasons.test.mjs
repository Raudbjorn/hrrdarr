import test from 'node:test';
import assert from 'node:assert/strict';
import { eventReason, refusedByProfile } from '../src/lib/release-reasons.ts';

test('Import anyway is offered only when nothing but the profile refuses the file', () => {
  assert.equal(refusedByProfile(['quality_rejected', 'quality_not_allowed', 'hc021_unresolved_attempt']), true);
  assert.equal(refusedByProfile(['quality_rejected', 'sample_file']), false);
  assert.equal(refusedByProfile(['quality_rejected', 'quality_not_allowed', 'filename_target_mismatch']), false);
  assert.equal(refusedByProfile(['quality_rejected']), false);
  assert.equal(refusedByProfile(['cutoff_met']), false);
});

test('a search that read too much is not described as waiting for a choice', () => {
  assert.match(eventReason('search_limit'), /more results/);
  assert.match(eventReason('candidate_limit'), /already waiting/);
});
