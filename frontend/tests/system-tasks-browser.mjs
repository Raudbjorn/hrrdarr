import { answerConfirm } from './playwright.mjs';
// Own the installed listener, web bundle and database. Exercise a real backup
// before controlling task replies to reproduce races and interrupted requests.
import assert from 'node:assert/strict';
import { randomBytes, randomUUID } from 'node:crypto';
import { cp, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { withInstalledServer } from './installed-loopback.mjs';
import { launchChromium } from './playwright.mjs';
import { navigate } from './workspace.mjs';

process.umask(0o077);
const root = await mkdtemp(join(tmpdir(), 'hrr-tasks-'));
const executable = join(root, 'hrrdarr'), database = join(root, 'tasks.db');
const key = randomBytes(32).toString('hex'), password = randomBytes(24).toString('hex');
const tasks = '/api/v1/system/tasks';
let phase = 'prepare installation', failed = false, token;
function inspect(text) {
  if ([key, password, token].some(secret => secret && text.includes(secret))) failed = true;
}

async function exercise(page, origin) {
  let simulate;
  const writes = [], reads = [];
  page.setDefaultTimeout(15000);
  page.on('pageerror', () => { failed = true; });
  await page.route('**/*', route => {
    const req = route.request(), url = new URL(req.url());
    if (url.origin !== origin) { failed = true; return route.abort(); }
    if (!url.pathname.startsWith(tasks)) return route.continue();
    if (!req.headers()['x-csrf-token']) { failed = true; return route.abort(); }
    const path = url.pathname.slice(tasks.length);
    if (req.method() === 'GET') reads.push(path);
    else writes.push([path, req.postDataJSON()]);
    if (simulate) return simulate(route, path);
    if (req.method() !== 'GET' && path !== '/backup/run') { failed = true; return route.abort(); }
    return route.continue();
  });
  const button = name => page.getByRole('button', { name, exact: true });
  const field = name => page.getByLabel(name, { exact: true });
  const tracked = page.getByRole('region', { name: 'Tracked command' });
  const details = page.getByRole('region', { name: 'Task details' });
  const confirm = async (accept, pattern) => {
    const question = await answerConfirm(page, accept);
    if (!pattern.test(question)) failed = true;
  };
  phase = 'create administrator';
  await page.goto(origin + '/');
  token = (await readFile(database + '.setup', 'utf8')).trim();
  await field('Setup token').fill(token);
  await field('Administrator username').fill('owner');
  await field('New password').fill(password);
  await button('Create administrator').click();
  await button('Sign out').waitFor();

  phase = 'read live task detail and run backup';
  // Exercise the compact workspace menu as well as direct reloads below.
  await navigate(page, 'Tasks');
  await page.getByRole('heading', { name: 'System tasks', exact: true }).waitFor();
  assert.equal(new URL(page.url()).hash, '#/system/tasks');
  await button('Backup').press('Enter');
  await details.getByText('Last result').waitFor();
  const response = page.waitForResponse(r => new URL(r.url()).pathname === tasks + '/backup/run');
  await button('Run now').click();
  await confirm(true, /Run Backup/);
  const accepted = await response;
  assert.ok(accepted.ok());
  const backup = await accepted.json();
  await tracked.getByText(backup.id).waitFor();
  await tracked.getByText('succeeded', { exact: true }).waitFor();
  assert.ok(reads.includes('/backup/runs/' + backup.id));
  assert.equal(writes.length, 1);
  await button('Stop tracking').click();

  phase = 'confirm destructive work and enforce task revision';
  const path = '/recycle-tv';
  const running = {
    id: randomUUID(), status: 'running', started_at: 1800000000, completed_at: null,
    detail: 'Checking eligible files', priority: 'high', progress: 25, cancellable: true,
  };
  const newer = { ...running, id: randomUUID(), detail: 'Another scheduled run' };
  const task = {
    key: 'recycle-tv', name: 'Clean TV recycle bin', media_type: 'tv', interval_seconds: 86400,
    last_run_at: null, next_run_at: 1800001000, result: null, command: null,
    can_run: true, revision: 'a'.repeat(64),
  };
  const list = { ...task, key: 'list-' + randomUUID(), name: 'Sync import list - TV', result: 'invalid_settings' };
  let connection = 'offline', attempt = 0;
  simulate = (route, routePath) => {
    const json = (body, status = 200) => route.fulfill({ json: body, status });
    if (routePath === '') return json({ items: [task, list], total: 2, offset: 0, limit: 50 });
    if (routePath === path) return json(task);
    if (routePath === path + '/run') {
      attempt++;
      if (attempt === 1) return json({ error: { message: 'Schedule changed.' } }, 409);
      if (attempt === 2) return route.abort('connectionreset');
      task.command = newer;
      task.can_run = false;
      return json(running, 202);
    }
    if (routePath === path + '/runs/' + running.id) {
      if (connection === 'offline') return route.abort('connectionreset');
      if (connection === 'expired') return json({}, 401);
      return json({ ...running, status: 'succeeded', completed_at: 1800000001, detail: 'Original command completed', cancellable: false });
    }
    if (routePath === path + '/runs/' + newer.id + '/cancel') {
      task.command = { ...newer, status: 'cancelled', completed_at: 1800000002, detail: 'Cancellation recorded', cancellable: false };
      return route.abort('connectionreset');
    }
    if (routePath === path + '/runs/' + newer.id) return json(task.command);
    return json({ error: { message: 'Unknown task.' } }, 404);
  };

  await page.reload();
  const listRow = page.getByRole('row').filter({ hasText: list.name });
  await listRow.getByText(/list settings are incomplete or invalid/).waitFor();
  assert.equal(await listRow.getByRole('link', { name: 'Open import lists' }).getAttribute('href'), '#/settings/lists');
  await button(task.name).click();
  await details.getByText('1 day').waitFor();
  const cleanup = /permanently removes eligible files/;
  await button('Run now').click();
  // A live refresh cannot acquire the slot while a write is being confirmed.
  await page.locator('dialog[open]:has(#confirm-title)').waitFor();
  assert.ok(await page.locator('button').filter({hasText:/^Refresh tasks$/}).isDisabled());
  await confirm(false, cleanup);
  assert.ok(await button('Refresh tasks').isEnabled());
  assert.equal(writes.length, 1);
  await button('Run now').click();
  await confirm(true, cleanup);
  await page.getByRole('alert').filter({ hasText: 'Schedule changed.' }).waitFor();
  assert.equal(await tracked.count(), 0);

  phase = 'show uncertainty without replaying a dropped POST';
  await button('Run now').click();
  await confirm(true, cleanup);
  await tracked.getByRole('alert').filter({ hasText: 'No command ID received' }).waitFor();
  await page.reload();
  await tracked.getByRole('alert').filter({ hasText: 'No command ID received' }).waitFor();
  assert.equal(attempt, 2);
  await button('Stop tracking').click();

  phase = 'reconnect to the accepted command after reload and sign-in';
  await button('Run now').click();
  await confirm(true, cleanup);
  await tracked.getByText(/Reconnecting/).waitFor();
  await details.getByText(newer.id).waitFor();
  await details.getByText('high', { exact: true }).waitFor();
  assert.equal(await details.getByRole('progressbar', { name: 'Command progress' }).getAttribute('value'), '25');
  assert.equal(await button('Run now').count(), 0);
  connection = 'expired';
  await page.reload();
  await button('Sign in').waitFor();
  connection = 'ready';
  await field('Username').fill('owner');
  await field('Password').fill(password);
  await button('Sign in').click();
  await tracked.getByText(/Original command completed/).waitFor();
  await tracked.getByText(running.id).waitFor();
  assert.equal(await tracked.getByText(newer.id).count(), 0);
  assert.deepEqual(writes.slice(1), Array(3).fill([path + '/run', { revision: task.revision }]));

  phase = 'read the exact cancellation result after disconnect';
  await button('Cancel run').click();
  await confirm(false, /Cancel Clean TV recycle bin/);
  assert.equal(writes.length, 4);
  await button('Cancel run').press('Enter');
  await confirm(true, /Cancel Clean TV recycle bin/);
  await tracked.getByText(/Cancellation recorded/).waitFor();
  await tracked.getByText(newer.id).waitFor();
  assert.equal(await button('Cancel run').count(), 0);
  assert.deepEqual(writes.slice(4), [[path + '/runs/' + newer.id + '/cancel', {}]]);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
}

try {
  await cp(process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/debug/hrrdarr', import.meta.url), executable);
  await cp(new URL('../dist/', import.meta.url), join(root, 'web'), { recursive: true });
  await withInstalledServer({ root, executable, database, key, inspect }, async origin => {
    const browser = await launchChromium();
    try {
      await exercise(await browser.newPage({ viewport: { width: 390, height: 844 }, serviceWorkers: 'block' }), origin);
    } finally { await browser.close(); }
  });
  assert.equal(failed, false);
  console.log('PASS installed task backup and simulated command recovery, rejection and cancellation');
} catch (error) {
  // Browser traces can include credentials and the one-time setup token.
  console.error('Failed during ' + phase, error.name, error.stack?.match(/system-tasks-browser\.mjs:\d+/)?.[0]);
  process.exitCode = 1;
} finally {
  await rm(root, { recursive: true, force: true });
}
