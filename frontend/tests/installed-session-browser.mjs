// Exercise the installed process and its own adjacent assets. Never connect to
// an operator-provided URL, inherit deployment settings or record form values.
import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { promisify } from 'node:util';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { cp, mkdtemp, readFile, rm, stat } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { launchChromium } from './playwright.mjs';

process.umask(0o077);
const binary = process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/release/hrrdarr', import.meta.url);
const root = await mkdtemp(join(tmpdir(), 'hrr-auth-'));
const executable = join(root, 'hrrdarr');
const database = join(root, 'library.db');
const setup = database + '.setup';
const key = randomBytes(32).toString('hex');
const password = randomBytes(24).toString('hex');
const replacement = randomBytes(24).toString('hex');
const resetFile = database + '.reset';
let token, recoveryToken;
const clientKeys = new Map();
let phase = 'copy binary and frontend/dist';
let browser;
let context;
let leaked = false;
let unexpectedRequest = false;
let pageError = false;

// Check the process output again after setup has supplied the one-use token.
// Playwright error messages can include form contents. Report only the phase.
function inspect(text) {
  if ([key, password, replacement, token, recoveryToken, ...clientKeys.values()].some(value => value && text.includes(value))) leaked = true;
}

async function withServer(run, basic = false) {
  phase = 'start installed loopback listener';
  const child = spawn(executable, [], {
    cwd: root, stdio: ['ignore', 'pipe', 'pipe'],
    env: {
      HOME: root, TMPDIR: root, PATH: process.env.PATH,
      ...(basic ? { HRRDARR_BASIC_LOGIN: 'true' } : {}),
      HRRDARR_PROVIDER_KEY: key, HRRDARR_DATABASE_PATH: database, HRRDARR_BIND: '127.0.0.1:0',
    },
  });
  const exited = new Promise(resolve => child.once('close', resolve));
  await once(child, 'spawn');
  const lines = createInterface({ input: child.stdout });
  let output = '';
  function capture(chunk) {
    output += chunk;
    if (output.length > 1024 * 1024) {
      child.kill('SIGKILL');
      output = output.slice(-1024);
      pageError = true;
    }
  }
  child.stdout.on('data', capture);
  child.stderr.on('data', capture);
  const timeout = setTimeout(() => child.kill('SIGKILL'), 30_000);
  try {
    for await (const line of lines) {
      const match = /^hrrdarr listening on (http:\/\/127\.0\.0\.1:\d+)$/.exec(line);
      if (match) {
        clearTimeout(timeout);
        await run(match[1]);
        return;
      }
    }
    throw Error('Listener unavailable');
  } finally {
    clearTimeout(timeout);
    lines.close();
    child.kill('SIGTERM');
    const force = setTimeout(() => child.kill('SIGKILL'), 8_000);
    try {
      await exited;
    } finally {
      clearTimeout(force);
      inspect(output);
    }
  }
}

async function issueRecovery() {
  phase = 'issue offline recovery for the stopped installation';
  await assert.rejects(stat(resetFile), { code: 'ENOENT' });
  const { stdout, stderr } = await promisify(execFile)(executable, ['issue-admin-reset', database], {
    cwd: root, env: { HOME: root, TMPDIR: root, PATH: process.env.PATH },
    timeout: 30_000, killSignal: 'SIGKILL', maxBuffer: 64 * 1024,
  });
  assert.equal((await stat(resetFile)).mode & 0o777, 0o600);
  recoveryToken = (await readFile(resetFile, 'utf8')).trim();
  assert.ok(recoveryToken && recoveryToken !== token);
  inspect(stdout);
  inspect(stderr);
}

async function check(origin, operation) {
  const firstRun = operation === 'setup';
  const recovering = operation === 'recover';
  phase = firstRun ? 'open setup' : 'open after restart';
  const page = await context.newPage();
  await page.setViewportSize({ width: firstRun ? 1280 : 390, height: 844 });
  page.setDefaultTimeout(12_000);
  page.on('console', message => inspect(message.text()));
  page.on('pageerror', () => { pageError = true; });
  let blankUrl;
  await page.route('**/*', route => {
    const url = route.request().url();
    inspect(url);
    if (url === blankUrl || new URL(url).origin === origin) return route.continue();
    unexpectedRequest = true;
    return route.abort();
  });
  const button = name => page.getByRole('button', { name, exact: true });
  const field = name => page.getByLabel(name, { exact: true });
  const signOut = async () => {
    phase = 'sign out and reload';
    await button('Sign out').click();
    await button('Sign in').waitFor();
    assert.ok(await page.evaluate(() => !sessionStorage.getItem('hrrdarr.session-proof')));
    await page.reload();
    await button('Sign in').waitFor();
  };
  await page.goto(origin + '/#/settings/ui');
  if (firstRun) {
    phase = 'create administrator from owner-only file';
    assert.equal((await stat(setup)).mode & 0o777, 0o600);
    token = (await readFile(setup, 'utf8')).trim();
    assert.ok(token);
    await field('Setup token').fill(token);
    await field('Administrator username').fill('owner');
    await field('New password').fill(password);
    await button('Create administrator').click();
    await button('Sign out').waitFor();
    await signOut();
  }
  await assert.rejects(stat(setup), { code: 'ENOENT' });
  if (recovering) {
    phase = 'navigate recovery by keyboard on a phone';
    await button('Use a recovery token').press('Enter');
    await field('Reset token').waitFor();
    assert.equal(await page.title(), 'Reset administrator · hrrdarr');
    assert.ok(await field('Reset token').evaluate(node => document.activeElement === node));
    await button('Back to sign in').press('Enter');
    assert.ok(await field('Username').evaluate(node => document.activeElement === node));
    await button('Use a recovery token').press('Enter');
    phase = 'recover administrator and consume the private reset file';
    await field('Reset token').fill(recoveryToken);
    await field('Administrator username').fill('recovered');
    await field('New password').fill('short');
    await button('Reset account and revoke keys').click();
    // A valid reset token must survive local password validation. The error
    // should address the password without directing the owner to a setup file.
    await page.getByRole('alert').filter({ hasText: 'Use a password of 12 to 256 bytes.' }).waitFor();
    assert.ok(await field('Reset token').inputValue() === recoveryToken);
    await field('New password').fill(replacement);
    await button('Reset account and revoke keys').click();
    await button('Sign out').waitFor();
    await assert.rejects(stat(resetFile), { code: 'ENOENT' });
    await signOut();
  }
  phase = recovering ? 'sign in with the recovered account' : 'sign in';
  await field('Username').fill(recovering ? 'recovered' : 'owner');
  await field('Password').fill(recovering ? replacement : password);
  // Check the header exchange once after restart and forms again after recovery.
  const basic = field('Use HTTP Basic for sign-in');
  assert.equal(await button('Sign in with OpenID Connect').count(), 0);
  if (!firstRun && !recovering) {
    assert.equal(await basic.isChecked(), false);
    await basic.check();
  } else {
    assert.equal(await basic.count(), 0);
  }
  await button('Sign in').click();
  await button('Sign out').waitFor();
  const library = page.getByLabel('Starting library');
  if (firstRun) {
    phase = 'isolate tab state between two loopback origins';
    const hasProof = () => page.evaluate(() => sessionStorage.getItem('hrrdarr.session-proof') !== null);
    assert.equal(await hasProof(), true);
    const blank = createServer((_req, res) => res.writeHead(200, {'content-type':'text/html'}).end('<title>Other port</title>'));
    blank.listen(0, '127.0.0.1');
    await once(blank, 'listening');
    try {
      blankUrl = 'http://127.0.0.1:' + blank.address().port + '/';
      assert.notEqual(new URL(blankUrl).origin, origin);
      await page.goto(blankUrl);
      assert.equal(await hasProof(), false);
      await page.goto(origin + '/#/settings/ui');
      await button('Sign out').waitFor();
    } finally {
      blankUrl = undefined;
      blank.close();
    }
    phase = 'save and reload preferences';
    await library.selectOption('movies');
    await button('Save UI settings').click();
    await page.getByText('Library preferences saved.').waitFor();
    await page.reload();
  }
  phase = 'read saved preference';
  assert.equal(await library.inputValue(), 'movies');
  phase = 'verify independent installed application clients';
  await page.goto(origin + '/#/settings/general');
  const apps = ['Sonarr', 'Radarr', 'Native'];
  for (const name of apps) {
    if (firstRun) {
      await button('Generate ' + name + ' key').click();
      await button('Confirm generation').click();
      const value = await field('New ' + name + ' key').inputValue();
      assert.ok(/^[a-f0-9]{32}$/.test(value));
      clientKeys.set(name, value);
      await button('Hide key').click();
    }
    // Active keys survive an ordinary restart. Only after reset should
    // each row offer generation again instead of rotation.
    await button((recovering ? 'Generate ' : 'Rotate ') + name + ' key').waitFor();
  }
  for (const name of apps) {
    const url = name === 'Native' ? origin + '/api/v1/config/ui'
      : origin + '/' + name.toLowerCase() + '/api/v3/system/status';
    for (const [owner, value] of clientKeys) {
      const response = await fetch(url, {
        headers: { 'X-Api-Key': value }, redirect: 'error', signal: AbortSignal.timeout(10_000),
      });
      assert.equal(response.status, !recovering && owner === name ? 200 : 401);
      assert.equal(response.headers.get('cache-control'), 'no-store');
      const body = await response.text();
      inspect(body);
      if (response.ok && name !== 'Native') assert.equal(JSON.parse(body).appName, name);
    }
  }
  inspect(await page.locator('body').innerText());
  if (firstRun) {
    phase = 'export both signed-in calendars without sharing a subscription URL';
    await page.goto(origin + '/#/calendar');
    await page.getByText(/Live subscriptions are unavailable/).waitFor();
    assert.equal(await page.locator('a[href^="webcal:"]').count(), 0);
    for (const domain of ['TV', 'Movies']) {
      const [calendar] = await Promise.all([
        page.waitForEvent('download'), button('Download ' + domain + ' calendar').click(),
      ]);
      assert.equal(calendar.suggestedFilename(), domain.toLowerCase() + '.ics');
      assert.ok((await readFile(await calendar.path(), 'utf8')).startsWith('BEGIN:VCALENDAR'));
      await calendar.delete();
    }
    phase = 'download a private backup using the installed session';
    await page.goto(origin + '/#/system/backup');
    await button('Back up now').click();
    const download = page.getByRole('button', {name:/^Download hrrdarr_backup_/}).first();
    await download.waitFor({timeout:60_000});
    const [file] = await Promise.all([page.waitForEvent('download'), download.click()]);
    assert.match(file.suggestedFilename(), /^hrrdarr_backup_.*\.zip$/);
    assert.ok((await stat(await file.path())).size > 0);
    await file.delete();
  }
  // Keep the first login active in this browser across the server restart.
  // The account and settings should survive, while the session should expire.
  if (!firstRun) await signOut();
  await page.close();
}

try {
  await cp(binary, executable);
  await cp(new URL('../dist/', import.meta.url), join(root, 'web'), { recursive: true });
  phase = 'launch Chromium';
  process.env.TMPDIR = root;
  browser = await launchChromium();
  context = await browser.newContext({ serviceWorkers: 'block' });
  await withServer(origin => check(origin, 'setup'));
  await withServer(origin => check(origin, 'restart'), true);
  await issueRecovery();
  await withServer(origin => check(origin, 'recover'));
  phase = 'check page errors, request origins and credential redaction';
  assert.ok(!leaked && !unexpectedRequest && !pageError);
  console.log('Installed administrator setup, login, preferences, V3 application isolation, restart, offline recovery and key revocation passed.');
} catch {
  console.error('Failed to ' + phase + '.');
  process.exitCode = 1;
} finally {
  try {
    await browser?.close();
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}
