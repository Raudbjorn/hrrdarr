import { answerConfirm } from './playwright.mjs';
// Independent administrator sessions and process lifetimes share only this fixture.
// The interrupted save reaches the real server. Drop its reply after commit.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { cp, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { withInstalledServer } from './installed-loopback.mjs';
import { launchChromium } from './playwright.mjs';

process.umask(0o077);
const root = await mkdtemp(join(tmpdir(), 'hrr-general-'));
const executable = join(root, 'hrrdarr'), database = join(root, 'host.db');
const key = randomBytes(32).toString('hex'), password = randomBytes(24).toString('hex');
const path = '/api/v1/config/host/preferences', base = '/media/tools';
const writes = [];
let phase = 'prepare installation', failed = false, token, browser, dropReply = false;
function inspect(text) {
  if ([key, password, token].some(secret => secret && text.includes(secret))) failed = true;
}

async function open(origin, prefix = '', setup = false) {
  const page = await browser.newPage({ viewport: { width: 375, height: 812 }, serviceWorkers: 'block' });
  page.setDefaultTimeout(15000);
  page.on('pageerror', () => { failed = true; });
  await page.route('**/*', async route => {
    const request = route.request(), url = new URL(request.url());
    if (url.origin !== origin || (prefix && url.pathname.startsWith('/api/'))) {
      failed = true;
      return route.abort();
    }
    if (url.pathname === prefix + path) {
      if (!request.headers()['x-csrf-token']) { failed = true; return route.abort(); }
      if (request.method() === 'PUT') {
        writes.push(request.postDataJSON());
        if (dropReply) {
          dropReply = false;
          const response = await route.fetch({ maxRedirects: 0 });
          if (response.status() !== 200) failed = true;
          return route.abort('connectionreset');
        }
      }
    }
    return route.continue();
  });

  const label = name => page.getByLabel(name, { exact: true });
  const button = name => page.getByRole('button', { name, exact: true });
  await page.goto(origin + prefix + '/#/settings/general');
  if (setup) {
    token = (await readFile(database + '.setup', 'utf8')).trim();
    await label('Setup token').fill(token);
  }
  await label(setup ? 'Administrator username' : 'Username').fill('owner');
  await label(setup ? 'New password' : 'Password').fill(password);
  await button(setup ? 'Create administrator' : 'Sign in').click();
  await button('Generate Native key').waitFor();
  const host = page.getByRole('region', { name: 'Host preferences' });
  const save = button('Save host settings');
  await save.waitFor();
  const text = name => host.getByRole('textbox', { name, exact: true });
  const choice = name => host.getByRole('combobox', { name, exact: true });
  const group = name => host.getByRole('group', { name, exact: true });
  const confirm = async (message, accept) => {
    const question = await answerConfirm(page, accept);
    if (!question.includes(message)) failed = true;
  };
  const submit = async status => {
    const [reply] = await Promise.all([
      page.waitForResponse(r => r.url() === origin + prefix + path && r.request().method() === 'PUT'),
      save.click(),
    ]);
    assert.equal(reply.status(), status);
  };
  return { page, host, save, text, choice, group, confirm, submit, reload: button('Reload host settings') };
}

try {
  await cp(process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/debug/hrrdarr', import.meta.url), executable);
  await cp(new URL('../dist/', import.meta.url), join(root, 'web'), { recursive: true });
  browser = await launchChromium();
  const fixture = { root, executable, database, key, inspect };
  await withInstalledServer(fixture, async origin => {
    phase = 'check installed defaults and validation';
    const a = await open(origin, '', true);
    await a.host.getByText('No restart required').waitFor();
    await a.group('Bind address').getByText('HRRDARR_BIND').waitFor();
    await a.group('Allowed hosts').getByText(/127\.0\.0\.1, localhost/).waitFor();
    assert.ok(await a.save.isDisabled());
    await a.text('Bind address').fill('0.0.0.0:8800');
    await a.host.getByRole('alert').filter({ hasText: 'loopback' }).waitFor();
    assert.ok(await a.save.isDisabled());
    await a.text('Bind address').fill('127.0.0.1:8800');
    await a.choice('TLS').selectOption('proxy');
    await a.host.getByRole('alert').filter({ hasText: 'trusted networks' }).waitFor();
    assert.ok(await a.save.isDisabled());
    await a.choice('TLS').selectOption('');
    assert.equal(writes.length, 0);

    phase = 'store an overridden bind without changing the running listener';
    await a.submit(200);
    await a.host.getByText('Host settings saved.').waitFor();
    await a.host.getByText('No restart required').waitFor();
    assert.equal(await a.group('Bind address').getByText('127.0.0.1:0', { exact: true }).count(), 2);
    assert.equal(writes[0].stored.bind, '127.0.0.1:8800');
    // Reasoning (#908): HostValues now stores all 21 host, security/OIDC, proxy, and logging/analytics preferences.
    assert.equal(Object.keys(writes[0].stored).length, 21);

    phase = 'retain a stale draft after a competing administrator save';
    const b = await open(origin);
    await a.choice('Request log level').selectOption('error');
    await b.choice('Request log level').selectOption('warn');
    await b.submit(200);
    await b.page.close();
    await a.submit(409);
    await a.host.getByRole('alert').filter({ hasText: 'another session' }).waitFor();
    assert.equal(await a.choice('Request log level').inputValue(), 'error');
    assert.ok(await a.save.isDisabled());
    await a.reload.click();
    await a.confirm('Replace this draft', false);
    assert.equal(await a.choice('Request log level').inputValue(), 'error');
    await a.reload.click();
    await a.confirm('Replace this draft', true);
    await a.group('Request log level').locator('dd').filter({ hasText: /^warn$/ }).waitFor();
    assert.equal(await a.choice('Request log level').inputValue(), 'warn');

    // A valid proxy no longer needs a probe. The server rejects an empty port even if URL accepts it.
    phase = 'reject an outbound proxy with an empty port';
    await a.text('Outbound proxy').fill('http://127.0.0.1:');
    await a.submit(400);
    await a.host.getByRole('alert').filter({ hasText: 'server rejected' }).waitFor();
    await a.text('Outbound proxy').fill('');

    phase = 'confirm connection changes and recover a lost successful reply';
    await a.text('URL base').fill(base);
    await a.text('Allowed hosts').fill('127.0.0.1,localhost');
    await a.text('Trusted networks').fill('192.0.2.0/24');
    await a.choice('Update channel').selectOption('preview');
    await a.save.click();
    await a.confirm('Save connection changes', false);
    assert.equal(writes.length, 4);
    dropReply = true;
    await a.save.press('Enter');
    await a.confirm('Save connection changes', true);
    await a.host.getByText(/stored host settings match your draft/).waitFor();
    await a.host.getByText('Restart required', { exact: true }).waitFor();
    assert.deepEqual(writes.map(write => write.revision), [1, 2, 2, 3, 3]);
    assert.ok(await a.save.isDisabled());
    await a.page.close();
  });

  phase = 'restart on the saved URL base and verify active values';
  await withInstalledServer(fixture, async origin => {
    const a = await open(origin, base);
    await a.host.getByText('No restart required').waitFor();
    assert.equal(await a.text('Bind address').inputValue(), '127.0.0.1:8800');
    assert.equal(await a.choice('Request log level').inputValue(), 'warn');
    assert.equal(await a.choice('Update channel').inputValue(), 'preview');
    assert.equal(await a.group('URL base').getByText(base, { exact: true }).count(), 2);
    await a.group('URL base').getByText('Stored setting').waitFor();
    assert.equal(await a.page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    assert.equal(writes.length, 5);

    phase = 'restore the original defaults using the prefixed settings API';
    for (const name of ['Bind address', 'Allowed hosts', 'Trusted networks', 'URL base']) await a.text(name).fill('');
    for (const name of ['Request log level', 'Update channel']) await a.choice(name).selectOption('');
    await Promise.all([a.confirm('Save connection changes', true), a.submit(200)]);
    await a.host.getByText('Restart required', { exact: true }).waitFor();
    assert.equal(Object.values(writes[5].stored).every(value => value === ''), true);
    await a.page.close();
  });
  phase = 'verify the root URL and defaults after a final restart';
  await withInstalledServer(fixture, async origin => {
    const a = await open(origin);
    await a.host.getByText('No restart required').waitFor();
    assert.equal(await a.text('URL base').inputValue(), '');
    assert.equal(await a.choice('Request log level').inputValue(), '');
    await a.group('URL base').getByText('Built-in default').waitFor();
    assert.equal(writes.length, 6);
    await a.page.close();
  });
  assert.equal(failed, false);
  console.log('PASS installed General settings, environment precedence, validation, concurrent edits, dropped reply and restart');
} catch (error) {
  // Browser error dumps can include credentials and the one-time setup token.
  console.error('Failed during ' + phase, error.name, error.stack?.match(/general-settings-browser\.mjs:\d+/)?.[0]);
  process.exitCode = 1;
} finally {
  await browser?.close();
  await rm(root, { recursive: true, force: true });
}
