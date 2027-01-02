import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { shard } from './run-browser-shard.mjs';

test('the workflow covers every browser script and both installed profiles without duplicate shards', () => {
  const workflow = readFileSync(new URL('../../.github/workflows/ci.yml',import.meta.url),'utf8');
  const matrix = workflow.match(/^ +shard: \[(.*)\]$/m)[1].replaceAll('"','').split(', ');
  const entries = matrix.flatMap(shard);
  const expected = readdirSync(import.meta.dirname)
    .filter(file=>file.endsWith('-browser.mjs')).map(file=>file.replace(/-browser\.mjs$/,''));
  expected.push('installed-session', 'installed-navigation', 'installed-automation --manual-tv');
  assert.deepEqual(entries.map(entry=>entry.name).sort(),expected.sort());
  assert.deepEqual(entries.find(entry=>entry.name==='scene-refresh').args,['run-ui-fixture.mjs','scene-refresh']);
  assert.deepEqual(entries.find(entry=>entry.name==='ranked-releases').args,['ranked-releases-browser.mjs']);
  assert.throws(()=>shard('0/6'));
  assert.throws(()=>shard('7/6'));
});
