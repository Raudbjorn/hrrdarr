// Screenshot directories for frontend/tests/*-browser.mjs scripts.
// UI_SCREENSHOT_DIR, when set, must be an absolute path. It is created if missing and resolved
// through symlinks. When it is unset, scripts that always capture write to a fresh private
// directory under the OS temp dir (TMPDIR), and opt-in scripts skip their screenshots.
// The chosen directory is printed as `[screenshots] <dir>` on stderr.
import { mkdir, mkdtemp, realpath } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { isAbsolute, join } from 'node:path';

export const SCREENSHOT_DIR_ENV = 'UI_SCREENSHOT_DIR';
const SCOPE = /^[a-z0-9][a-z0-9-]*$/;

async function requestedDir(env) {
  const dir = env[SCREENSHOT_DIR_ENV];
  if (!dir) return null;
  if (!isAbsolute(dir)) throw new Error(`${SCREENSHOT_DIR_ENV} must be an absolute path, got "${dir}".`);
  await mkdir(dir, { recursive: true });
  return realpath(dir);
}

/**
 * Directory for a script that always captures screenshots: UI_SCREENSHOT_DIR, or else a new
 * `hrrdarr-<scope>-XXXXXX` directory under the OS temp dir.
 */
export async function screenshotDir(scope, env = process.env) {
  if (!SCOPE.test(scope)) throw new Error(`Invalid screenshot scope "${scope}".`);
  const dir = (await requestedDir(env)) ?? (await realpath(await mkdtemp(join(tmpdir(), `hrrdarr-${scope}-`))));
  console.error(`[screenshots] ${dir}`);
  return dir;
}

/** Directory for a script whose screenshots are opt-in: null when UI_SCREENSHOT_DIR is unset. */
export async function optionalScreenshotDir(env = process.env) {
  const dir = await requestedDir(env);
  if (dir) console.error(`[screenshots] ${dir}`);
  return dir;
}
