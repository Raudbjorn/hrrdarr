// Run against an installed bundle and binary. No Vite server or mocked responses.
// Copies both calendar subscription links from the page and reads them without a session (#458).
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { cp, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { withInstalledServer } from './installed-loopback.mjs';
import { launchChromium } from './playwright.mjs';

process.umask(0o077);
const root = await mkdtemp(join(tmpdir(), 'hrr-ical-'));
const executable = join(root, 'hrrdarr'), database = join(root, 'library.db');
const key = randomBytes(32).toString('hex'), password = randomBytes(24).toString('hex');
const secrets = [key, password];
let failed = false, browser, phase = 'copy installation';
const inspect = text => { if (secrets.some(secret => text.includes(secret))) failed = true; };
try {
  await cp(process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/debug/hrrdarr', import.meta.url), executable);
  await cp(new URL('../dist/', import.meta.url), join(root, 'web'), { recursive: true });
  browser = await launchChromium();
  await withInstalledServer({ root, executable, database, key, inspect }, async origin => {
    const context = await browser.newContext();
    await context.grantPermissions(['clipboard-read', 'clipboard-write'], { origin });
    const page = await context.newPage();
    page.setDefaultTimeout(15_000);
    page.on('console', message => inspect(message.text()));
    page.on('pageerror', () => { failed = true; });
    const button = name => page.getByRole('button', { name, exact: true });
    const field = name => page.getByLabel(name, { exact: true });

    phase = 'create the administrator';
    const token = (await readFile(database + '.setup', 'utf8')).trim();
    secrets.push(token);
    await page.goto(origin);
    await field('Setup token').fill(token);
    await field('Administrator username').fill('owner');
    await field('New password').fill(password);
    await button('Create administrator').click();
    await button('Skip setup').click();

    phase = 'generate application keys';
    await page.goto(origin + '/#/settings/general');
    const keys = {};
    for (const name of ['Sonarr', 'Radarr']) {
      await button(`Generate ${name} key`).click();
      await button('Confirm generation').click();
      keys[name] = await field(`New ${name} key`).inputValue();
      secrets.push(keys[name]);
      await button('Hide key').click();
    }

    await page.goto(origin + '/#/calendar');
    for (const [name, application] of [['TV', 'Sonarr'], ['Movies', 'Radarr']]) {
      phase = `subscribe to ${name}`;
      const open = button(`Subscribe to ${name} calendar`);
      await open.click();
      const input = field(`${application} application key`);
      assert.equal(await input.getAttribute('type'), 'password');
      await input.fill(keys[application]);
      const link = field(`${name} subscription link`);
      assert.equal((await link.inputValue()).includes(keys[application]), false, 'the key starts hidden');
      await button('Show key').click();
      const shown = await link.inputValue();
      await button('Hide key').click();
      await button(`Copy ${name} subscription link`).click();
      await page.getByText(`${name} subscription link copied.`, { exact: true }).waitFor();
      const copied = await page.evaluate(() => navigator.clipboard.readText());
      assert.equal(copied, shown);
      assert.ok(copied.startsWith(`${origin}/${application.toLowerCase()}/feed/v3/calendar/`));

      // This request comes from outside the browser, so it has no session.
      const reply = await fetch(copied, { redirect: 'error' });
      assert.equal(reply.status, 200);
      assert.match(reply.headers.get('content-type'), /^text\/calendar/);
      const text = await reply.text();
      assert.ok(text.startsWith('BEGIN:VCALENDAR\r\n') && text.endsWith('END:VCALENDAR\r\n'));
      const refused = new URL(copied);
      refused.searchParams.delete('apikey');
      assert.equal((await fetch(refused)).status, 401);

      await input.press('Escape');
      await open.and(page.locator(':focus')).waitFor();
      await open.click();
      assert.equal(await input.inputValue(), '', 'closing forgets the key');
      await open.click();
    }
    await context.close();
  });
  assert.equal(failed, false, 'a secret reached the console or log, or the page failed');
  console.log('installed-calendar-browser.mjs: both subscription links work without a session');
} catch (error) {
  // Never print a request URL: it can hold a key.
  let text = String(error?.stack ?? error);
  for (const secret of secrets) text = text.replaceAll(secret, '<secret>');
  console.error(`Failed: ${phase}\n${text}`);
  process.exitCode = 1;
} finally {
  await browser?.close();
  await rm(root, { recursive: true, force: true });
}
