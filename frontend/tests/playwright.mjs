// Shared Playwright entry point for every frontend/tests/*-browser.mjs script.
// Resolves the `playwright` devDependency locked in frontend/package-lock.json, launches
// Chromium, records which module/browser build actually ran, and turns missing prerequisites
// into setup instructions instead of bare module or executable errors.
import { createRequire } from 'node:module';
import { readFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';

const require = createRequire(import.meta.url);
const SETUP_HINT = 'Run "npm --prefix frontend ci", then "npm --prefix frontend run browser:install" for the matching Chromium, or set PLAYWRIGHT_EXECUTABLE to a compatible Chromium binary.';

// Negative browser assertions need an observation window: allow a duplicate submit or a
// just-released response to cross the route boundary before checking that nothing changed.
export const REQUEST_SETTLE_MS = 250;

/**
 * Loads the repository-locked `playwright` package, or an explicit `PLAYWRIGHT_MODULE`
 * (path to a Playwright `index.mjs`) when the operator overrides module resolution.
 */
export async function loadPlaywright() {
  const override = process.env.PLAYWRIGHT_MODULE;
  if (override) {
    try {
      return await import(pathToFileURL(override).href);
    } catch (error) {
      throw new Error(`Could not import PLAYWRIGHT_MODULE (${override}): ${error?.message ?? error}`);
    }
  }
  try {
    return await import('playwright');
  } catch (error) {
    throw new Error(`The locked Playwright dependency is not installed. ${SETUP_HINT} Cause: ${error?.message ?? error}`);
  }
}

/** Version of the locked package and the Chromium build it was released against, or null. */
export async function lockedPlaywright() {
  try {
    const playwrightPkg = require.resolve('playwright/package.json');
    const corePkg = createRequire(playwrightPkg).resolve('playwright-core/package.json');
    const { version } = JSON.parse(await readFile(playwrightPkg, 'utf8'));
    const { browsers } = JSON.parse(await readFile(join(dirname(corePkg), 'browsers.json'), 'utf8'));
    return { version, chromium: browsers.find((b) => b.name === 'chromium')?.browserVersion ?? null };
  } catch (error) {
    console.warn(`[browser] Could not read locked Playwright metadata: ${error?.message ?? error}`);
    return null;
  }
}

/**
 * Launches headless Chromium from PLAYWRIGHT_EXECUTABLE when set, otherwise the
 * Playwright-managed build matching the locked package. Logs browser provenance to stderr.
 */
export async function launchChromium(options = {}) {
  const { chromium } = await loadPlaywright();
  const executablePath = process.env.PLAYWRIGHT_EXECUTABLE || undefined;
  let browser;
  try {
    browser = await chromium.launch({ headless: true, ...(executablePath ? { executablePath } : {}), ...options });
  } catch (error) {
    const from = executablePath ? ` from PLAYWRIGHT_EXECUTABLE (${executablePath})` : '';
    throw new Error(`Failed to launch Chromium${from}. ${SETUP_HINT} Cause: ${error?.message ?? error}`);
  }
  const override = process.env.PLAYWRIGHT_MODULE;
  const locked = override ? null : await lockedPlaywright();
  const module = override ? `PLAYWRIGHT_MODULE ${override}` : `playwright ${locked?.version ?? 'unknown'} (frontend lockfile)`;
  const source = executablePath ? `PLAYWRIGHT_EXECUTABLE ${executablePath}` : 'the Playwright-managed install';
  const expected = locked?.chromium ? `; the locked package expects Chromium ${locked.chromium}` : '';
  console.error(`[browser] ${module}; Chromium ${browser.version()} from ${source}${expected}`);
  return browser;
}
