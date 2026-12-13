import test from 'node:test';
import assert from 'node:assert/strict';
import fs, { readFile, readdir } from 'node:fs/promises';
import { syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadPlaywright, launchChromium, lockedPlaywright } from './playwright.mjs';

const testsDir = dirname(fileURLToPath(import.meta.url));
const frontendDir = join(testsDir, '..');

async function withEnv(vars, fn) {
  const previous = Object.fromEntries(Object.keys(vars).map((k) => [k, process.env[k]]));
  for (const [k, v] of Object.entries(vars)) {
    if (v === undefined) delete process.env[k];
    else process.env[k] = v;
  }
  try {
    return await fn();
  } finally {
    for (const [k, v] of Object.entries(previous)) {
      if (v === undefined) delete process.env[k];
      else process.env[k] = v;
    }
  }
}

test('loadPlaywright resolves repository-locked playwright without PLAYWRIGHT_MODULE', async () => {
  await withEnv({ PLAYWRIGHT_MODULE: undefined }, async () => {
    const pw = await loadPlaywright();
    assert.equal(typeof pw.chromium?.launch, 'function');
  });
});

test('the installed playwright is the exact version declared and locked', async () => {
  const pkg = JSON.parse(await readFile(join(frontendDir, 'package.json'), 'utf8'));
  const lock = JSON.parse(await readFile(join(frontendDir, 'package-lock.json'), 'utf8'));
  const declared = pkg.devDependencies.playwright;
  assert.match(declared, /^\d+\.\d+\.\d+$/, 'playwright must be pinned to an exact version');
  assert.equal(lock.packages['node_modules/playwright'].version, declared);
  assert.equal(lock.packages['node_modules/playwright-core'].version, declared);
  const locked = await lockedPlaywright();
  assert.equal(locked?.version, declared);
  assert.match(locked?.chromium ?? '', /^\d+\.\d+\.\d+\.\d+$/, 'browsers.json must name the expected Chromium build');
});

test('lockedPlaywright reports the cause when browser metadata cannot be read', async (t) => {
  const warn = t.mock.method(console, 'warn', () => {});
  const read = t.mock.method(fs, 'readFile', async () => { throw new Error('metadata read denied'); });
  syncBuiltinESMExports();
  try {
    assert.equal(await lockedPlaywright(), null);
    const warning = warn.mock.calls.flatMap((call) => call.arguments).join(' ');
    assert.match(warning, /Playwright.*metadata read denied/);
    assert.match(warning, /npm --prefix frontend ci/);
  } finally {
    read.mock.restore();
    syncBuiltinESMExports();
  }
});

async function overrideModule(t) {
  const dir = await fs.mkdtemp(join(tmpdir(), 'playwright-override-'));
  t.after(() => fs.rm(dir, { recursive: true, force: true }));
  const entry = join(dir, 'index.mjs');
  await fs.writeFile(entry, `export const chromium = { launch: async () => ({ version: () => '123.4.5.6' }) };`);
  return entry;
}

test('launchChromium distinguishes the override version and browser from the locked baseline', async (t) => {
  const entry = await overrideModule(t);
  await fs.writeFile(join(dirname(entry), 'package.json'), '{"name":"playwright","version":"9.8.7"}');
  const locked = await lockedPlaywright();
  const log = t.mock.method(console, 'error', () => {});
  await withEnv({ PLAYWRIGHT_MODULE: entry, PLAYWRIGHT_EXECUTABLE: '/custom/chromium' }, () => launchChromium());
  const report = log.mock.calls.flatMap((call) => call.arguments).join(' ');
  assert.ok(report.includes(`playwright 9.8.7 (PLAYWRIGHT_MODULE ${entry})`), report);
  assert.ok(report.includes(`locked playwright ${locked.version}`), report);
  assert.ok(report.includes(`expects Chromium ${locked.chromium}`), report);
  assert.match(report, /Chromium 123\.4\.5\.6 from PLAYWRIGHT_EXECUTABLE \/custom\/chromium/);
});

test('an override without package metadata still launches and warns instead of claiming the locked version', async (t) => {
  const entry = await overrideModule(t);
  const warn = t.mock.method(console, 'warn', () => {});
  const log = t.mock.method(console, 'error', () => {});
  await withEnv({ PLAYWRIGHT_MODULE: entry, PLAYWRIGHT_EXECUTABLE: undefined }, () => launchChromium());
  assert.match(warn.mock.calls.flatMap((call) => call.arguments).join(' '), /PLAYWRIGHT_MODULE.*package\.json.*ENOENT/);
  const report = log.mock.calls.flatMap((call) => call.arguments).join(' ');
  assert.ok(report.includes(`playwright unknown (PLAYWRIGHT_MODULE ${entry})`), report);
  assert.match(report, /Chromium 123\.4\.5\.6 from the Playwright-managed install/);
});

test('loadPlaywright fails with an actionable error for an invalid PLAYWRIGHT_MODULE override', async () => {
  await withEnv({ PLAYWRIGHT_MODULE: '/nonexistent/hrrdarr-missing-playwright/index.mjs' }, async () => {
    await assert.rejects(() => loadPlaywright(), /Could not import PLAYWRIGHT_MODULE/);
  });
});

test('launchChromium names the setup commands when the browser executable is missing', async () => {
  await withEnv({ PLAYWRIGHT_MODULE: undefined, PLAYWRIGHT_EXECUTABLE: '/nonexistent/hrrdarr-missing-chromium' }, async () => {
    await assert.rejects(
      () => launchChromium(),
      (error) => {
        assert.match(error.message, /Failed to launch Chromium from PLAYWRIGHT_EXECUTABLE \(\/nonexistent\/hrrdarr-missing-chromium\)/);
        assert.match(error.message, /npm --prefix frontend run browser:install/);
        return true;
      },
    );
  });
});

test('every browser script launches through the shared locked-dependency loader', async () => {
  const scripts = (await readdir(testsDir)).filter((f) => f.endsWith('-browser.mjs'));
  assert.ok(scripts.length > 0);
  for (const file of scripts) {
    const source = await readFile(join(testsDir, file), 'utf8');
    assert.match(source, /\.\/playwright\.mjs/, `${file} must use tests/playwright.mjs`);
    assert.match(source, /launchChromium\(/, `${file} must launch via launchChromium`);
    assert.doesNotMatch(source, /\/usr\/lib\/node_modules|chromium\.launch\(/, `${file} must not bypass the locked dependency`);
  }
});
