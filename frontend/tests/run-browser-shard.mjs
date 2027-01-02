// Keep one release build separate from the parallel debug and mock journeys.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync, readdirSync } from 'node:fs';
import { dirname, join } from 'node:path';

const release = new Set(['import-list-cleanup', 'queue-grab', 'system-updates']);
const both = new Set(['installed-session', 'installed-navigation']);
const suffix = '-browser.mjs';
const root = import.meta.dirname;

export function plan() {
  const debug = [], optimized = [];
  for (const file of readdirSync(root).filter(name => name.endsWith(suffix)).sort()) {
    const name = file.slice(0, -suffix.length);
    // Scripts accepting UI_URL get a private fixture even if they intercept some requests.
    const fixture = /\bUI_URL\b/.test(readFileSync(join(root, file), 'utf8'));
    const entry = { name, args: fixture ? ['run-ui-fixture.mjs', name] : [file] };
    if (!release.has(name)) debug.push(entry);
    if (release.has(name) || both.has(name)) optimized.push(entry);
    if (name === 'installed-automation') debug.push({ name: name + ' --manual-tv', args: [file, '--manual-tv'] });
  }
  return { debug, optimized };
}

export function shard(label) {
  const {debug, optimized} = plan();
  if (label === 'release') return optimized;
  assert.match(label, /^[1-9]\d*\/[1-9]\d*$/, 'Expected INDEX/TOTAL or release');
  const [index, total] = label.split('/').map(Number);
  assert.ok(index <= total && total <= debug.length, 'Invalid or empty browser shard');
  return debug.filter((_, i) => i % total === index - 1);
}

if (import.meta.main) {
  const failures = [];
  for (const {name, args:[script, ...args]} of shard(process.argv[2])) {
    console.log('::group::' + name);
    const result = spawnSync(process.execPath, [join(root, script), ...args], {
      // The wrapper needs up to 30 minutes to build, then startup, browser and teardown.
      cwd: dirname(root), stdio: 'inherit', timeout: ((script === 'run-ui-fixture.mjs' ? 30 : 0) + (name === 'library' ? 23 : 13)) * 60_000,
    });
    console.log('::endgroup::');
    if (result.status !== 0) {
      console.error(name, result.error?.message ?? result.signal ?? result.status);
      failures.push(name);
    }
  }
  if (failures.length) {
    console.error('Failed browser journeys', failures);
    process.exitCode = 1;
  }
}
