import test from 'node:test';
import assert from 'node:assert/strict';
import { rescanSettled, rescanText, unmatchedReason } from '../src/lib/rescan-state.ts';

const command = fields => ({ status: 'succeeded', files_adopted: 0, files_removed: 0, skip_reason: null, error_code: null, ...fields });

test('a finished scan says what it found', () => {
  // Counters only describe the final attempt, even when earlier attempts committed files.
  assert.equal(rescanText(command({ attempts: 2, files_adopted: 0, files_removed: 0 })), 'Scan finished after a retry.');
  assert.equal(rescanText(command({})), 'Scan finished. Nothing new was found.');
  assert.equal(rescanText(command({ files_adopted: 1 })), 'Scan finished. 1 file added to the library.');
  assert.equal(rescanText(command({ files_adopted: 0, files_removed: 2 })), 'Scan finished. 0 files added to the library. 2 files no longer on disk.');
});

test('a scan that changed nothing explains why and keeps unknown codes', () => {
  assert.match(rescanText(command({ status: 'skipped', skip_reason: 'root_missing' })), /mounted/);
  assert.match(rescanText(command({ status: 'failed', error_code: 'storage_error' })), /permissions/);
  assert.match(rescanText(command({ status: 'failed', error_code: 'new_code' })), /new_code/);
});

test('files that were found but not used are not called nothing', () => {
  assert.equal(rescanText(command({ files_unmatched: 2 })), 'Scan finished. 0 files added to the library.');
  assert.match(unmatchedReason('named_by_date'), /not Daily/);
  assert.match(unmatchedReason('new_reason'), /new_reason/);
});

test('only terminal states end the polling', () => {
  assert.deepEqual(['queued', 'running', 'retry_wait', 'succeeded', 'skipped', 'failed', 'cancelled'].map(status => rescanSettled({ status })),
    [false, false, false, true, true, true, true]);
});
