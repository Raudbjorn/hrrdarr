import assert from 'node:assert/strict';
import test from 'node:test';
import { reason, statusLabel, timeLeft, transfer } from '../src/lib/download-status.ts';

const job = (over = {}) => ({
  status: 'downloading', diagnostic: null, progress: 0.5, size_bytes: 1024 ** 3, remaining_bytes: 512 * 1024 ** 2,
  eta_seconds: 600, completed: false, ...over
});

test('queue rows say what the client reports in words', () => {
  assert.equal(statusLabel(job()), 'Downloading · 50%');
  assert.equal(reason(job()), null);
  assert.equal(reason(job({ diagnostic: 'error' })), 'The client reports an error');
  assert.equal(reason(job({ diagnostic: 'error', message: 'Repair failed' })), 'Repair failed');
  assert.match(reason(job({ diagnostic: 'disk_full', message: 'write error' })), /disk is full.*: write error$/);
  assert.equal(reason(job({ diagnostic: 'from_a_newer_server' })), 'from_a_newer_server');
});

test('queue rows show size and time left only while something is left', () => {
  assert.equal(transfer(job()), '512 MiB of 1.0 GiB left · about 10 min');
  assert.equal(transfer(job({ eta_seconds: null })), '512 MiB of 1.0 GiB left · time left unknown');
  assert.equal(transfer(job({ status: 'paused' })), '512 MiB of 1.0 GiB left · not transferring');
  assert.equal(transfer(job({ completed: true, status: 'completed', remaining_bytes: 0 })), '1.0 GiB');
  assert.equal(transfer(job({ size_bytes: 0, remaining_bytes: null })), 'Unknown size');
  assert.equal(timeLeft(59), '1 min');
  assert.equal(timeLeft(3 * 3600 + 120), '3 h 2 min');
  assert.equal(timeLeft(93_784), '1 d 2 h');
});

test('a failed job keeps its own cause, and a warning does not claim that nothing arrives', () => {
  assert.equal(reason(job({ status: 'failed', diagnostic: 'moving', message: 'FAILURE/MOVE' })), 'FAILURE/MOVE');
  assert.match(reason(job({ status: 'failed', diagnostic: 'disk_full', message: 'FAILURE/SPACE' })), /disk is full.*FAILURE\/SPACE/);
  assert.doesNotMatch(transfer(job({ status: 'warning' })), /not transferring/);
});
