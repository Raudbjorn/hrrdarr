import test from 'node:test';
import assert from 'node:assert/strict';
import fs, { readFile, readdir } from 'node:fs/promises';
import { syncBuiltinESMExports } from 'node:module';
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
    assert.match(warn.mock.calls.flatMap((call) => call.arguments).join(' '), /Playwright.*metadata read denied/);
  } finally {
    read.mock.restore();
    syncBuiltinESMExports();
  }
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
