import assert from 'node:assert/strict';
import { mkdtemp, readdir, readFile, realpath, rm, stat, symlink } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { optionalScreenshotDir, screenshotDir } from './screenshots.mjs';

const here = dirname(fileURLToPath(import.meta.url));
// Assembled at runtime so that searching frontend/tests for the git-ignored root stays empty.
const ignoredRoot = ['.do', 'not', 'commit'].join('-');

test('an unset UI_SCREENSHOT_DIR gives each always-capturing run a fresh temp directory', async () => {
  const [first, second] = [await screenshotDir('probe', {}), await screenshotDir('probe', {})];
  try {
    assert.notEqual(first, second);
    for (const dir of [first, second]) {
      assert.match(basename(dir), /^hrrdarr-probe-/);
      assert.ok((await stat(dir)).isDirectory());
    }
  } finally {
    await Promise.all([first, second].map(dir => rm(dir, { recursive: true, force: true })));
  }
});

test('opt-in screenshots are skipped when UI_SCREENSHOT_DIR is unset or empty', async () => {
  assert.equal(await optionalScreenshotDir({}), null);
  assert.equal(await optionalScreenshotDir({ UI_SCREENSHOT_DIR: '' }), null);
});

test('a set UI_SCREENSHOT_DIR must be absolute, is created and is resolved through symlinks', async () => {
  // Canonical root: the helpers return realpath(), and the OS temp dir may itself be a symlink
  // (for example /var -> /private/var on macOS).
  const root = await realpath(await mkdtemp(join(tmpdir(), 'hrrdarr-screenshots-test-')));
  try {
    await assert.rejects(screenshotDir('probe', { UI_SCREENSHOT_DIR: 'relative/shots' }), /absolute path/);
    await assert.rejects(optionalScreenshotDir({ UI_SCREENSHOT_DIR: './shots' }), /absolute path/);
    const target = join(root, 'nested', 'shots');
    assert.equal(await screenshotDir('probe', { UI_SCREENSHOT_DIR: target }), target);
    assert.equal(await optionalScreenshotDir({ UI_SCREENSHOT_DIR: target }), target);
    const link = join(root, 'link');
    await symlink(target, link);
    assert.equal(await screenshotDir('probe', { UI_SCREENSHOT_DIR: link }), target);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('the screenshot scope cannot escape the temp directory', async () => {
  for (const scope of ['', '../x', 'a/b', 'UPPER']) await assert.rejects(screenshotDir(scope, {}), /Invalid screenshot scope/);
});

test('browser scripts take screenshot directories only from the shared helper', async () => {
  const scripts = (await readdir(here)).filter(name => name.endsWith('-browser.mjs'));
  assert.ok(scripts.length > 0);
  for (const name of scripts) {
    const source = await readFile(join(here, name), 'utf8');
    assert.ok(!source.includes(ignoredRoot), `${name} depends on a git-ignored path`);
    assert.doesNotMatch(source, /UI_SCREENSHOT_DIR/, `${name} reads UI_SCREENSHOT_DIR instead of using ./screenshots.mjs`);
  }
});
