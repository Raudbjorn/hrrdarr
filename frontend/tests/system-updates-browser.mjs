// Use an isolated installation, disposable signing key and inert artifacts.
// The source is a sibling of both application and data. Nothing is installed.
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
let browser, worker, exited, phase = 'prepare fixture';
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
    if (request.method() === 'POST' && url.pathname === '/api/v1/system/updates/check') manual++;
    return route.continue();
  });
  const button = name => page.getByRole('button', { name, exact: true });
  const field = name => page.getByLabel(name, { exact: true });
  await page.goto(origin + '/#/system/updates');
  await field('Setup token').fill((await readFile(database + '.setup', 'utf8')).trim());
  await field('Administrator username').fill('owner');
  await field('New password').fill(randomBytes(24).toString('hex'));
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
  assert.equal(failed, false);
  assert.equal((await page.locator('body').innerText()).includes(pinned), false);
  console.log('Installed update checks passed, one scheduled and two manual.');
} catch {
  // Never echo browser form contents or generated values on failure.
  throw Error('Installed release test failed during ' + phase);
} finally {
  worker?.kill('SIGKILL');
  await exited;
  await browser?.close();
  await rm(root, { recursive: true, force: true });
}
