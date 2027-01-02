// Shared Playwright entry point for every frontend/tests/*-browser.mjs script.
// Resolves the `playwright` devDependency locked in frontend/package-lock.json, launches
// Chromium, records which module/browser build actually ran, and turns missing prerequisites
// into setup instructions instead of bare module or executable errors.
import { createRequire } from 'node:module';
import { readFile, realpath } from 'node:fs/promises';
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

async function packageVersion(path) {
  const { version } = JSON.parse(await readFile(path, 'utf8'));
  if (typeof version !== 'string' || !version.trim()) throw new Error(`Missing version in ${path}`);
  return version;
}

async function overrideVersion(entry) {
  try {
    return await packageVersion(join(dirname(await realpath(entry)), 'package.json'));
  } catch (error) {
    console.warn(`[browser] Could not read PLAYWRIGHT_MODULE metadata (${entry}). Check the package.json beside index.mjs. Cause: ${error?.message ?? error}`);
    return 'unknown';
  }
}

/** Version of the locked package and the Chromium build it was released against, or null. */
export async function lockedPlaywright() {
  try {
    const playwrightPkg = require.resolve('playwright/package.json');
    const corePkg = createRequire(playwrightPkg).resolve('playwright-core/package.json');
    const version = await packageVersion(playwrightPkg);
    const { browsers } = JSON.parse(await readFile(join(dirname(corePkg), 'browsers.json'), 'utf8'));
    const chromium = browsers.find((b) => b.name === 'chromium')?.browserVersion;
    if (typeof chromium !== 'string' || !chromium.trim()) throw new Error('Missing Chromium browserVersion in playwright-core/browsers.json');
    return { version, chromium };
  } catch (error) {
    console.warn(`[browser] Could not read locked Playwright metadata: ${error?.message ?? error}. Run "npm --prefix frontend ci".`);
    return null;
  }
}

/**
 * Launches headless Chromium from PLAYWRIGHT_EXECUTABLE when set, otherwise the
 * Playwright-managed build matching the loaded package. Logs browser provenance to stderr.
 * A temporary profile path requests a persistent browser context as the return value.
 */
export async function launchChromium(options = {}, profile) {
  const override = process.env.PLAYWRIGHT_MODULE;
  const { chromium } = await loadPlaywright();
  const executablePath = process.env.PLAYWRIGHT_EXECUTABLE || undefined;
  let browser;
  try {
    const config = { headless: true, ...(executablePath ? { executablePath } : {}), ...options };
    // Native zoom is a browser profile setting. Only that fixture needs a persistent context.
    browser = profile
      ? await chromium.launchPersistentContext(profile, config)
      : await chromium.launch(config);
  } catch (error) {
    const from = executablePath ? ` from PLAYWRIGHT_EXECUTABLE (${executablePath})` : '';
    throw new Error(`Failed to launch Chromium${from}. ${SETUP_HINT} Cause: ${error?.message ?? error}`);
  }
  const locked = await lockedPlaywright();
  const module = override ? `playwright ${await overrideVersion(override)} (PLAYWRIGHT_MODULE ${override}); ` : '';
  const baseline = `locked playwright ${locked?.version ?? 'unknown'} (frontend lockfile) expects Chromium ${locked?.chromium ?? 'unknown'}`;
  const source = executablePath ? `PLAYWRIGHT_EXECUTABLE ${executablePath}` : 'the Playwright-managed install';
  console.error(`[browser] ${module}${baseline}; Chromium ${(profile ? browser.browser() : browser).version()} from ${source}`);
  return browser;
}

// Exercise the real controls, even when the opener waits for a server response.
export async function answerConfirm(page, accept = true) {
  const modal = page.locator('dialog[open]:has(#confirm-title)');
  const message = await modal.locator('#confirm-message').innerText();
  const buttons = modal.locator('button');
  await (accept ? buttons.last() : buttons.first()).click();
  return message;
}

export async function watchConfirms(page, decide = () => true) {
  const modal = page.locator('dialog[open]:has(#confirm-title)');
  try {
    while (!page.isClosed()) {
      await modal.waitFor({timeout:0});
      await answerConfirm(page, decide(await modal.locator('#confirm-message').innerText()));
    }
  } catch (error) {
    if (!page.isClosed() && !error.message.includes('has been closed')) throw error;
  }
}
