// The page reaches the server through an owned relay, so closing the relay is a stopped server.
import assert from 'node:assert/strict';
import { connect, createServer } from 'node:net';
import { once } from 'node:events';
import { navigate } from './workspace.mjs';
import { launchChromium } from './playwright.mjs';

const upstream = new URL(process.env.UI_URL ?? '');
assert.equal(upstream.hostname, '127.0.0.1');
const sockets = new Set();
let relay, port = 0;
async function start() {
  relay = createServer(client => {
    const server = connect(Number(upstream.port), upstream.hostname);
    for (const [from, to] of [[client, server], [server, client]]) {
      sockets.add(from);
      from.on('error', () => to.destroy());
      from.on('close', () => { sockets.delete(from); to.destroy(); });
      from.pipe(to);
    }
  });
  relay.listen(port, '127.0.0.1');
  await once(relay, 'listening');
  port = relay.address().port;
}
async function stop() {
  const closed = once(relay, 'close');
  relay.close();
  for (const socket of sockets) socket.destroy();
  await closed;
}

await start();
const browser = await launchChromium();
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(20_000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  // Vite's own client would reload the page when its socket returns.
  await page.routeWebSocket(/.*/, () => {});
  let loads = 0;
  page.on('load', () => { loads++; });
  await page.goto(`http://127.0.0.1:${port}`);

  const notice = page.getByRole('status').filter({ hasText: 'Can’t reach hrrdarr. Retrying…' });
  const alerts = () => page.getByRole('alert').filter({ visible: true }).allTextContents();
  const away = async () => { await notice.waitFor(); assert.equal(await notice.count(), 1); };

  // Tags: rows stay, the draft stays, and the list reloads without a click.
  await navigate(page, 'Tags');
  const tags = page.getByRole('region', { name: 'Tags settings', exact: true });
  const field = tags.getByLabel('Tag label', { exact: true });
  await field.fill('before-outage');
  await tags.getByRole('button', { name: 'Create tag', exact: true }).click();
  await tags.getByText('Tag saved.', { exact: true }).waitFor();
  const row = tags.getByText('before-outage', { exact: true });
  await row.waitFor();
  await field.fill('draft');
  await stop();
  await tags.getByRole('button', { name: 'Reload tags', exact: true }).click();
  await away();
  assert.ok(await row.isVisible());
  assert.deepEqual(await alerts(), []);
  assert.equal(await tags.getByText('usage changed', { exact: false }).count(), 0);
  await start();
  await notice.waitFor({ state: 'hidden' });
  await tags.getByRole('button', { name: 'Rename before-outage', exact: true }).and(page.locator(':enabled')).waitFor();
  assert.equal(await field.inputValue(), 'draft');

  // A page that was idle during the outage also reads again. A write in flight stays unknown.
  await stop();
  await tags.getByRole('button', { name: 'Create tag', exact: true }).click();
  await tags.getByText('Write outcome unknown.', { exact: false }).waitFor();
  await away();
  assert.ok(!(await alerts()).join(' ').includes('Failed to fetch'));
  await start();
  await notice.waitFor({ state: 'hidden' });
  assert.ok(await tags.getByText('Write outcome unknown.', { exact: false }).isVisible());
  assert.equal(await field.inputValue(), 'draft');
  await tags.getByRole('button', { name: 'Reload tags', exact: true }).click();
  await tags.getByText('Write outcome unknown.', { exact: false }).waitFor({ state: 'hidden' });

  // Queue: opened while the server is away, it shows no error and fills in by itself.
  await stop();
  await navigate(page, 'Queue');
  await away();
  await page.waitForTimeout(6_000); // One poll interval must not add errors.
  assert.deepEqual(await alerts(), []);
  assert.equal(await notice.count(), 1);
  const read = page.waitForResponse(response => response.url().includes('/api/v1/providers') && response.ok());
  await start();
  await notice.waitFor({ state: 'hidden' });
  await read;
  assert.deepEqual((await alerts()).filter(text => /fetch|connection/i.test(text)), []);
  assert.equal(loads, 1);
  assert.deepEqual(errors, []);
  console.log('Server outage: one notice, no panel errors, recovery without clicks.');
} finally {
  await browser.close();
  await stop();
}
