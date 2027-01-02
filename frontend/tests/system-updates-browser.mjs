import { answerConfirm } from './playwright.mjs';
// Use an isolated installation, disposable signing key and inert artifacts.
// The source is a sibling of both application and data. Only the final UI
// scenarios simulate a launcher. No artifact is executed or installed.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash, generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { launchChromium } from './playwright.mjs';

process.umask(0o077);
const root = await mkdtemp(join(tmpdir(), 'hrrdarr-release-'));
const app = join(root, 'app'), data = join(root, 'data'), source = join(root, 'source');
const database = join(data, 'instance.db');
const executable = join(app, 'hrrdarr');
const binary = process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/release/hrrdarr', import.meta.url);
const { publicKey, privateKey } = generateKeyPairSync('ed25519');
const pinned = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url').toString('hex');
const sha = input => createHash('sha256').update(input).digest('hex');
const arch = { x64: 'x86_64', arm64: 'aarch64' }[process.arch];
let browser, worker, exited, simulateLauncher, phase = 'prepare fixture';
let failed = false, manual = 0;

try {
  assert.ok(arch && process.platform === 'linux');
  for (const dir of [app, data, source]) await mkdir(dir);
  await cp(binary, executable);
  await cp(new URL('../dist/', import.meta.url), join(app, 'web'), { recursive: true });
  const manifest = Buffer.from(JSON.stringify({
    format: 1, product: 'hrrdarr', version: '2.0.0', channel: 'preview',
    target: arch + '-unknown-linux-gnu', binary_sha256: sha('binary'), web_sha256: sha('web'),
  }));
  await writeFile(join(source, 'manifest.json'), manifest);
  await writeFile(join(source, 'manifest.sig'), sign(null, manifest, privateKey));
  await writeFile(join(source, 'hrrdarr'), 'binary');
  const bundle = join(source, 'web.tar.gz');
  await writeFile(bundle, 'web');

  phase = 'launch private listener';
  worker = spawn(executable, [], {
    cwd: data, stdio: ['ignore', 'pipe', 'ignore'],
    env: {
      HOME: data, TMPDIR: data, PATH: process.env.PATH,
      HRRDARR_DATABASE_PATH: database, HRRDARR_BIND: '127.0.0.1:0',
      HRRDARR_UPDATE_DIRECTORY: source, HRRDARR_UPDATE_PUBLIC_KEY: pinned, HRRDARR_UPDATE_CHANNEL: 'preview',
    },
  });
  exited = new Promise(resolve => worker.once('close', resolve));
  const timer = setTimeout(() => worker.kill('SIGKILL'), 45000);
  let origin;
  try {
    for await (const line of createInterface({ input: worker.stdout })) {
      const match = /^hrrdarr listening on (http:\/\/127\.0\.0\.1:\d+)$/.exec(line);
      if (match) { origin = match[1]; break; }
    }
    assert.ok(origin);
  } finally { clearTimeout(timer); }

  phase = 'set up owner';
  browser = await launchChromium();
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, serviceWorkers: 'block' });
  page.setDefaultTimeout(15000);
  page.on('pageerror', () => { failed = true; });
  await page.route('**/*', route => {
    const request = route.request(), url = new URL(request.url());
    if (url.origin !== origin) { failed = true; return route.abort(); }
    if (simulateLauncher && url.pathname.startsWith('/api/v1/system/updates')) {
      if (!request.headers()['x-csrf-token']) failed = true;
      return simulateLauncher(route, url.pathname);
    }
    if (url.pathname === '/api/v1/system/updates/install') { failed = true; return route.abort(); }
    if (request.method() === 'POST' && url.pathname === '/api/v1/system/updates/check') manual++;
    return route.continue();
  });
  const button = name => page.getByRole('button', { name, exact: true });
  const field = name => page.getByLabel(name, { exact: true });
  await page.goto(origin + '/#/system/updates');
  await field('Setup token').fill((await readFile(database + '.setup', 'utf8')).trim());
  await field('Administrator username').fill('owner');
  const password = randomBytes(24).toString('hex');
  await field('New password').fill(password);
  await button('Create administrator').click();
  await button('Sign out').waitFor();
  phase = 'verify startup, operator management and channel';
  await page.goto(origin + '/#/system/updates');
  await page.getByText(/In-app installation is unavailable/).waitFor();
  await page.getByText(/Channel preview/).waitFor();
  const latest = text => page.getByRole('status').filter({ hasText: text }).waitFor();
  await latest('Verified release 2.0.0 is newer.');
  phase = 'reject changed bundle';
  await writeFile(bundle, 'tampered');
  await button('Check for updates').press('Enter');
  await latest('Check failed. Browser bundle');
  phase = 'recover after supplying matching bundle';
  await writeFile(bundle, 'web');
  await button('Check for updates').click();
  await latest('Verified release 2.0.0 is newer.');
  await page.getByText('Recent checks since startup (3)').click();
  assert.equal(await page.getByRole('listitem').filter({ hasText: 'Manual' }).count(), 2);
  assert.equal(await page.getByRole('listitem').filter({ hasText: 'Scheduled' }).count(), 1);
  assert.equal(await page.getByRole('button', { name: /install|roll back/i }).count(), 0);
  assert.equal(manual, 2);

  // Keep the authenticated tab and use controlled launcher replies to exercise
  // failed checks, cancellation, a stale candidate, restart and rollback.
  phase = 'require a current verified candidate';
  let version = '0.1.0', reject = true, disconnect = false, restart = false;
  const installs = [];
  const checked = { checked_at: 1800000000, manual: true, result: { state: 'available', version: '2.0.0' } };
  const report = {
    channel: 'preview', target: arch + '-unknown-linux-gnu', unsupported: null,
    install_unavailable: null, checking: false, installations: [],
    history: [{ ...checked, result: { state: 'failed', reason: 'Invalid release manifest.' } }, checked],
  };
  let at = checked.checked_at;
  const record = (state, message) => {
    // The journal advances the same attempt from pending to a terminal state.
    if (report.installations[0]?.state === 'pending') report.installations.shift();
    report.installations.unshift({ version: '2.0.0', previous_version: '0.1.0', state, message, at: ++at });
  };
  simulateLauncher = (route, path) => {
    const req = route.request();
    if (path === '/api/v1/system/updates') return route.fulfill({ json: {
      version, operator_managed: false, installable: true, observations: [],
    } });
    if (path === '/api/v1/system/updates/check') {
      if (disconnect) return route.abort('connectionrefused');
      if (restart) return route.fulfill({ status: 401, json: { error: { message: 'Sign in again.' } } });
      if (req.method() === 'POST') report.history.unshift({ ...checked, checked_at: ++at });
      return route.fulfill({ json: report });
    }
    if (path !== '/api/v1/system/updates/install' || req.method() !== 'POST') {
      failed = true;
      return route.abort();
    }
    installs.push(req.postDataJSON());
    if (reject) return route.fulfill({ status: 409, json: { error: { message: 'Candidate changed.' } } });
    record('pending', 'Validating staged files.');
    if (restart) return route.abort('connectionreset');
    return route.fulfill({ status: 202, json: true });
  };
  const install = button('Install hrrdarr 2.0.0');
  await button('Refresh updates').click();
  await latest('Check failed. Invalid release manifest.');
  assert.equal(await install.count(), 0);
  await button('Check for updates').click();
  await install.waitFor();
  const confirm = async accept => {
    const question = await answerConfirm(page, accept);
    if (!question.includes('2.0.0')) failed = true;
  };
  phase = 'cancel and reject a stale candidate';
  await install.press('Enter');
  await confirm(false);
  assert.equal(installs.length, 0);
  await install.press('Enter');
  await confirm(true);
  await page.getByRole('alert').filter({ hasText: 'no longer applicable' }).waitFor();
  assert.equal(await install.count(), 0);
  reject = false;
  await button('Check for updates').click();
  phase = 'wait for the launcher without replaying installation';
  await install.click();
  await confirm(true);
  await latest('Validating staged files.');
  assert.equal(await install.count(), 0);
  assert.ok(await button('Check for updates').isDisabled());
  disconnect = true;
  await latest('Reconnecting to hrrdarr');
  record('restored', 'Readiness failed.');
  disconnect = false;
  await latest('Restored hrrdarr 0.1.0 after trying 2.0.0.');
  assert.deepEqual(installs, [{version:'2.0.0'}, {version:'2.0.0'}]);
  phase = 'show terminal states and refresh the running version';
  record('failed', 'Backup failed.');
  await button('Refresh updates').click();
  await page.getByRole('alert').filter({ hasText: 'Installation of 2.0.0 failed. Backup failed.' }).waitFor();
  phase = 'recover after a dropped acknowledgement and a new sign-in';
  await button('Check for updates').click();
  await install.waitFor();
  restart = true;
  await install.click();
  await confirm(true);
  await latest('No confirmation received for 2.0.0.');
  await button('Sign in').waitFor();
  restart = false;
  version = '2.0.0';
  record('installed', 'Readiness passed.');
  report.history.unshift({ ...checked, result: { state: 'current' } });
  await field('Username').fill('owner');
  await field('Password').fill(password);
  await button('Sign in').click();
  await latest('Installed hrrdarr 2.0.0.');
  await page.getByRole('heading', {name:'Running hrrdarr 2.0.0'}).waitFor();
  assert.equal(await install.count(), 0);
  await page.getByText('Installation history (3)').click();
  assert.equal(await page.getByRole('listitem').filter({hasText:'Readiness failed.'}).count(), 1);
  // Each POST required a separate confirmation, including the interrupted one.
  assert.equal(installs.length, 3);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  assert.equal(failed, false);
  assert.equal((await page.locator('body').innerText()).includes(pinned), false);
  console.log('Signed checks passed with one scheduled and two manual checks. Simulated launcher and restart scenarios passed.');
} catch {
  // Never echo browser form contents or generated values on failure.
  throw Error('Installed release test failed during ' + phase);
} finally {
  worker?.kill('SIGKILL');
  await exited;
  await browser?.close();
  await rm(root, { recursive: true, force: true });
}
