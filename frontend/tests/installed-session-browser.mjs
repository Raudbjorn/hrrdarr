// Exercise the installed process and its own adjacent assets. Never connect to
// an operator-provided URL, inherit deployment settings or record form values.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { cp, mkdtemp, readFile, rm, stat } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { withInstalledServer } from './installed-loopback.mjs';
import { launchChromium } from './playwright.mjs';
import { checkInstalledRoutes } from './installed-clients.mjs';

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

function withServer(run, basic = false) {
  phase = 'start installed loopback listener';
  return withInstalledServer({ root, executable, database, key, inspect, basic }, run);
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

// Archives contain both libraries. Check the client boundary independently
// of the signed-in operator's same-origin confirmation.
async function checkInstalledBackups(page, origin, csrf) {
  const native = '/api/v1/system';
  const selections = new Map();
  assert.ok(csrf);
  async function request(path, method, expected, data, confirmed = true) {
    const app = path.startsWith('/sonarr/') ? 'Sonarr' : 'Radarr';
    const headers = { Origin: origin };
    if (!path.startsWith('/api/')) headers['X-Api-Key'] = clientKeys.get(app);
    if (confirmed) headers['X-CSRF-Token'] = csrf;
    if (selections.has(path)) headers['If-Match'] = selections.get(path);
    if (Buffer.isBuffer(data)) headers['Content-Type'] = 'application/zip';
    phase = method + ' ' + path.split('/').slice(0, 5).join('/') + ' expecting ' + expected;
    const reply = await page.request.fetch(origin + path, {method, headers, data, timeout:30000, maxRedirects:0});
    assert.equal(reply.status(),expected);
    return reply;
  }
  const command = await (await request(native + '/backup-commands', 'POST', 202, {})).json();
  const deadline = Date.now() + 30000;
  let completed;
  do {
    await new Promise(resolve => setTimeout(resolve, 200));
    completed = await (await request(native + '/backup-commands/' + command.id, 'GET', 200)).json();
  } while (['queued','running'].includes(completed.status) && Date.now() < deadline);
  assert.equal(completed.status,'succeeded');
  const bytes = await (await request(native + '/backups/' + completed.backup_id + '/download','GET',200)).body();
  const selected = [];
  for (const app of ['sonarr','radarr']) {
    const path = '/' + app + '/api/v3/system/backup';
    const entries = await (await request(path,'GET',200)).json();
    const {id, type, name} = entries.find(entry => entry.name === completed.backup_name);
    const tag = '"' + type + '/' + name + '"';
    selections.set(path + '/' + id, tag);
    selections.set(path + '/restore/' + id, tag);
    selected.push([path,id]);
    await request(path + '/' + id,'DELETE',403,undefined,false);
    await request(path + '/restore/' + id,'POST',403,undefined,false);
    await request(path + '/restore/upload','POST',403,Buffer.from('invalid'),false);
    await request(path + '/restore/0','POST',404);
    for (const [endpoint, data] of [[id, undefined], ['upload', bytes]]) {
      const staged = await request(path + '/restore/' + endpoint, 'POST', 200, data);
      assert.deepEqual(await staged.json(), {restartRequired:true});
      await request(native + '/restore', 'DELETE', 204);
    }
  }
  const [[tv, tvId], [movies, movieId]] = selected;
  await request(movies + '/' + tvId, 'DELETE', 404);
  await request(tv + '/' + tvId, 'DELETE', 200);
  await request(movies + '/' + movieId, 'DELETE', 404);
  console.log('Both installed backup facades verified against an owned archive.');
}

async function check(origin, operation, application) {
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
    assert.ok(await page.evaluate(() => !localStorage.getItem('hrrdarr.session-proof')));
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
  if (operation === 'restart') {
    assert.equal(await basic.isChecked(), false);
    await basic.check();
  } else {
    assert.equal(await basic.count(), 0);
  }
  // Reasoning: commit d122d54e (#461) added `?keep=<bool>` to POST /api/v1/auth/basic so basic
  // sign-in carries the "Keep me signed in" choice; match by pathname so query params do not break.
  const [login] = await Promise.all([
    page.waitForResponse(reply => new URL(reply.url()).pathname ===
      (operation === 'restart' ? '/api/v1/auth/basic' : '/api/v1/auth/login')),
    button('Sign in').click(),
  ]);
  let csrf = (await login.json()).csrf_token;
  await button('Sign out').waitFor();
  if (operation === 'supervised-restart' || operation === 'supervised-shutdown') {
    const restarting = operation === 'supervised-restart';
    if (application) {
      const path = '/' + application.toLowerCase() + '/api/v3/system/' + (restarting ? 'restart' : 'shutdown');
      phase = 'require administrator confirmation for ' + path;
      // One application key alone must never stop the shared process.
      await control(origin, application, path, 403);
      const reply = await page.request.post(origin + path, {
        headers: {
          Origin: origin,
          'X-Api-Key': clientKeys.get(application),
          'X-CSRF-Token': await page.evaluate(() => localStorage.getItem('hrrdarr.session-proof')),
        },
        timeout: 10000, maxRedirects: 0,
      });
      assert.equal(reply.status(), 200);
      assert.deepEqual(await reply.json(), restarting ? { restarting: true } : { shuttingDown: true });
      await page.close();
      return;
    }
    phase = 'confirm ' + operation + ' in the installed status page';
    await page.goto(origin + '/#/system/status');
    await button(restarting ? 'Restart service' : 'Shut down service').click();
    const action = restarting ? 'restart' : 'shutdown';
    const [reply] = await Promise.all([
      page.waitForResponse(origin + '/api/v1/system/' + action),
      button('Confirm ' + action).press('Enter'),
    ]);
    assert.equal(reply.status(), 200);
    await page.getByText(restarting ? 'Restart accepted.' : 'Shutdown accepted.', { exact: false }).waitFor();
    await page.close();
    return;
  }
  const library = page.getByLabel('Starting library');
  if (firstRun) {
    phase = 'share the session with a second tab';
    const second = await context.newPage();
    const inSecond = name => second.getByRole('button', { name, exact: true });
    await second.goto(origin + '/#/settings/ui');
    await inSecond('Sign out').waitFor();
    assert.equal(await button('Sign out').isVisible(), true);
    await inSecond('Sign out').click();
    await button('Sign in').waitFor();
    await page.getByRole('alert').filter({ hasText: 'Your session ended in another tab.' }).waitFor();
    await field('Username').fill('owner');
    await field('Password').fill(password);
    // Reasoning: f4627512 (#364) signs out in the second tab and signs back in, revoking the
    // initial session proof; capture the new session's csrf_token for checkInstalledBackups.
    const previousCsrf = csrf;
    const [relogin] = await Promise.all([
      page.waitForResponse(origin + '/api/v1/auth/login'),
      button('Sign in').click(),
    ]);
    csrf = (await relogin.json()).csrf_token;
    assert.ok(csrf && csrf !== previousCsrf);
    await inSecond('Sign out').waitFor();
    await button('Sign out').waitFor();
    await second.close();
    phase = 'isolate the session proof between two loopback origins';
    const hasProof = () => page.evaluate(() => localStorage.getItem('hrrdarr.session-proof') !== null);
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
    const movies = page.getByRole('group', {name:'Movies',exact:true});
    await movies.getByText('Display and Calendar', {exact:true}).click();
    await movies.getByRole('combobox',{name:'Theme',exact:true}).selectOption('dark');
    await button('Save UI settings').click();
    await page.getByText('Library preferences saved.').waitFor();
    await page.reload();
  }
  phase = 'read saved preference';
  assert.equal(await library.inputValue(), 'movies');
  assert.equal(await page.locator('html').getAttribute('data-theme'), 'dark');
  async function checkConfirmation() {
    const surface = page.locator('.confirm:visible');
    await surface.waitFor();
    // These panels set their own light backgrounds. Verify the foreground and surface together.
    assert.ok(await surface.evaluate(node => {
      const style = getComputedStyle(node);
      return style.backgroundColor === getComputedStyle(node.closest('section')).backgroundColor &&
        style.color === getComputedStyle(document.body).color;
    }));
  }
  phase = 'verify independent installed application clients';
  await page.goto(origin + '/#/settings/general');
  const apps = ['Sonarr', 'Radarr', 'Native'];
  for (const name of apps) {
    if (firstRun) {
      await button('Generate ' + name + ' key').click();
      await checkConfirmation();
      await button('Confirm generation').click();
      const value = await field('New ' + name + ' key').inputValue();
      assert.ok(/^[a-f0-9]{32}$/.test(value));
      await checkConfirmation();
      clientKeys.set(name, value);
      await button('Hide key').click();
    }
    // Active keys survive an ordinary restart. Only after reset should
    // each row offer generation again instead of rotation.
    await button((recovering ? 'Generate ' : 'Rotate ') + name + ' key').waitFor();
  }
  if (firstRun) {
    await checkInstalledRoutes(origin, clientKeys, inspect, (label) => { phase = label; }, page);
    // The second-tab check signed in again, so read the proof of the current session.
    await checkInstalledBackups(page, origin, await page.evaluate(() => localStorage.getItem('hrrdarr.session-proof')));
  }
  phase = 'check native and prefixed application permissions';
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
  if (firstRun) {
    phase = 'verify operator route diagnostics on the mounted host';
    const [status] = await Promise.all([
      page.waitForResponse(origin + '/api/v1/system/status'),
      page.goto(origin + '/#/system/status'),
    ]);
    assert.equal(status.status(), 200);
    const {routes} = await status.json();
    assert.deepEqual(routes.duplicates, []);
    const templates = new Set(routes.items.map(row => row.method + ' ' + row.path));
    assert.equal(templates.size, routes.items.length);
    console.log('Installed runtime inventory', templates.size, 'distinct method and path pairs');
    for (const expected of [
      'GET /api/v1/auth/status', 'POST /api/v1/auth/keys/{application}/rotate',
      'POST /api/v1/commands/{id}/cancel', 'GET /api/v1/tv/root-folders',
      'GET /api/v1/movies/quality-profiles/{id}', 'GET /feed/v1/calendar/movies.ics',
      'GET /api/v1/system/status', 'POST /api/v1/system/restart', 'POST /api/v1/system/shutdown',
      'DELETE /api/v1/system/events', 'GET /api/v1/system/logs/{stream}/{filename}',
      'DELETE /api/v1/system/logs/{stream}', 'POST /api/v1/system/restore/upload',
      'GET /api/v1/system/tasks', 'GET /api/v1/system/tasks/{key}',
      'POST /api/v1/system/tasks/{key}/run', 'GET /api/v1/system/tasks/{key}/runs/{id}',
      'POST /api/v1/system/tasks/{key}/runs/{id}/cancel',
      'GET /sonarr/api/v3/system/status', 'GET /radarr/api/v3/system/status',
      'GET /sonarr/feed/v3/calendar/sonarr.ics', 'GET /radarr/feed/v3/calendar/Radarr.ics',
      'POST /radarr/api/v3/importlist/movie',
    ]) assert.ok(templates.has(expected), expected);
    assert.ok(!templates.has('GET /sonarr/api/v3/importlist/movie'));
    const inventory = page.getByRole('region', {name:'Runtime routes'});
    await inventory.getByText('No duplicate routes detected.').waitFor();
    await inventory.getByText('View routes (' + templates.size + ')').press('Enter');
    await inventory.getByRole('searchbox', {name:'Filter by method or path'}).fill('system/status');
    for (const mount of ['/api/v1','/sonarr/api/v3','/radarr/api/v3']) {
      await inventory.getByText('GET ' + mount + '/system/status', {exact:true}).waitFor();
    }
    // A cached operator report must not cross into a native application-key request.
    const clientStatus = await fetch(origin + '/api/v1/system/status', {
      headers: { 'X-Api-Key': clientKeys.get('Native') }, redirect: 'error', signal: AbortSignal.timeout(10_000),
    });
    assert.equal(clientStatus.status, 200);
    assert.equal((await clientStatus.json()).routes, null);
    phase = 'verify supervisor availability and cancel shutdown';
    await page.getByText('Restart requires a local supervisor.', { exact: false }).waitFor();
    assert.ok(await button('Restart service').isDisabled());
    await button('Shut down service').press('Enter');
    await button('Confirm shutdown').waitFor();
    await button('Cancel').press('Enter');
    await button('Shut down service').waitFor();
  }
  inspect(await page.locator('body').innerText());
  if (firstRun) {
    phase = 'export both signed-in calendars without sharing a subscription URL';
    await page.goto(origin + '/#/calendar');
    // Subscriptions exist (#458, #521, installed-calendar-browser.mjs), but only after a key is pasted.
    await page.getByText(/subscribe with an application key instead\./).waitFor();
    await button('Subscribe to TV calendar').click();
    await field('Sonarr application key').waitFor();
    assert.equal(await field('TV subscription link').count(), 0);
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
    await page.getByRole('button',{name:/^Delete hrrdarr_backup_/}).first().click();
    await checkConfirmation();
    await page.getByRole('alertdialog').getByRole('button',{name:'Cancel'}).click();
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

async function control(origin, owner, path, expected) {
  phase = 'verify ' + path + ' returns ' + expected;
  const reply = await fetch(origin + path, {
    method: 'POST', headers: { 'X-Api-Key': clientKeys.get(owner) },
    redirect: 'error', signal: AbortSignal.timeout(10000),
  });
  assert.equal(reply.status, expected);
  const body = await reply.text();
  inspect(body);
  if (reply.ok) assert.equal(JSON.parse(body), true);
}

try {
  await cp(binary, executable);
  await cp(new URL('../dist/', import.meta.url), join(root, 'web'), { recursive: true });
  phase = 'launch Chromium';
  process.env.TMPDIR = root;
  browser = await launchChromium();
  context = await browser.newContext({ serviceWorkers: 'block' });
  await withServer(async origin => {
    await check(origin, 'setup');
    await control(origin, 'Native', '/api/v1/system/restart', 503);
    await control(origin, 'Sonarr', '/radarr/api/v3/system/shutdown', 401);
  });
  // Only a replacement listener can serve the second generation. Exercise
  // native browser confirmation and both actions on each application mount.
  const supervised = { root, executable, database, key, inspect, supervised: true };
  await withInstalledServer(supervised, (origin, generation) =>
    check(origin, generation === 0 ? 'supervised-restart' : 'supervised-shutdown'));
  for (const owner of ['Sonarr', 'Radarr']) {
    await withInstalledServer(supervised, (origin, generation) =>
      check(origin, generation === 0 ? 'supervised-restart' : 'supervised-shutdown', owner));
  }
  await withServer(origin => check(origin, 'restart'), true);
  await issueRecovery();
  await withServer(origin => check(origin, 'recover'));
  phase = 'check page errors, request origins and credential redaction';
  assert.ok(!leaked && !unexpectedRequest && !pageError);
  console.log('Installed administrator setup, login, preferences, V3 application isolation, supervised restart and shutdown, offline recovery and key revocation passed.');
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
