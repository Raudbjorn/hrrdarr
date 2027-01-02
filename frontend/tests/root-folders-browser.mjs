import { watchConfirms } from './playwright.mjs';
// Real endpoints on the owned UI fixture: list, warn, add and remove root folders in both libraries.
import assert from 'node:assert/strict';
import { mkdir, readdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { launchChromium } from './playwright.mjs';

const origin = process.env.UI_URL, scratch = process.env.UI_SCRATCH;
assert.ok(origin && scratch);
assert.equal(new URL(origin).hostname, '127.0.0.1');
const browser = await launchChromium();
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(20_000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const dialogs = [];
  let accept = false;
  void watchConfirms(page, message => { dialogs.push(message); return accept; });
  const saved = async domain => (await (await page.request.get(`${origin}/api/v1/${domain}/root-folders`)).json()).items.map(root => root.path);

  await page.goto(`${origin}/#/settings/mediamanagement`);
  for (const [domain, label] of [['tv', 'TV'], ['movies', 'Movie']]) {
    const panel = page.getByRole('region', { name: `${label} root folders`, exact: true });
    const field = panel.getByLabel(/^Add a .* root folder$/);
    const add = panel.getByRole('button', { name: 'Add root folder', exact: true });
    const root = join(scratch, `root-panel-${domain}`), nested = join(root, 'Nested');
    await mkdir(nested, { recursive: true });
    await writeFile(join(nested, 'kept.mkv'), 'kept');
    await field.fill(root);
    await add.click();
    await panel.getByText(`Added ${root}.`, { exact: true }).waitFor();
    const row = panel.getByRole('listitem').filter({ has: page.getByText(root, { exact: true }) });
    await row.getByText('Accessible, writable', { exact: true }).waitFor();
    assert.match(await row.innerText(), /Free space\s*[\d.]+ [KMGT]iB of [\d.]+ [KMGT]iB/);
    assert.match(await row.innerText(), /Unmapped folders\s*1/);

    // A folder inside the root is refused by the first answer and added by the second.
    dialogs.length = 0;
    accept = false;
    await field.fill(nested);
    await add.click();
    await panel.locator('button:enabled', { hasText: 'Add root folder' }).waitFor();
    assert.match(dialogs[0], /overlaps the root folder/);
    assert.ok(!(await saved(domain)).includes(nested));
    accept = true;
    await add.click();
    await panel.getByText(`Added ${nested}.`, { exact: true }).waitFor();

    // Escape keeps the root. Confirming removes it and nothing else.
    const remove = panel.getByRole('button', { name: `Remove ${nested}`, exact: true });
    const confirm = panel.getByRole('group', { name: `Confirm removing ${nested}`, exact: true });
    await remove.click();
    await confirm.getByText('Files and library titles are not touched.', { exact: false }).waitFor();
    await page.keyboard.press('Escape');
    await confirm.waitFor({ state: 'hidden' });
    assert.ok((await saved(domain)).includes(nested));
    await remove.click();
    await confirm.getByRole('button', { name: 'Remove root folder', exact: true }).click();
    await panel.getByText(`Removed ${nested}. Its files were not touched.`, { exact: true }).waitFor();
    assert.ok(!(await saved(domain)).includes(nested));
    assert.deepEqual(await readdir(nested), ['kept.mkv']);

    // A collection that uses the root is named before removal and loses its monitoring.
    if (domain === 'movies') {
      const seeded = await page.request.post(`${origin}/api/fixture/collections-seed`, { data: {} });
      assert.ok(seeded.ok(), await seeded.text());
      const id = (await seeded.json()).collection_id;
      const roots = (await (await page.request.get(`${origin}/api/v1/movies/root-folders`)).json()).items;
      const assigned = await page.request.put(`${origin}/api/v1/movies/collections/${id}`, { data: { root_folder_id: roots.find(item => item.path === root).id } });
      assert.equal(assigned.status(), 200, await assigned.text());
      await panel.getByRole('button', { name: `Remove ${root}`, exact: true }).click();
      await panel.getByText('Collections that will no longer be monitored:', { exact: false }).waitFor();
      await page.keyboard.press('Escape');
    }
  }

  // Import existing keeps the path and the count apart, in the text and in the button's name.
  await page.goto(`${origin}/#/add/import`);
  const existing = page.getByRole('button', { name: join(scratch, 'root-panel-tv'), exact: true });
  await existing.waitFor();
  assert.match(await existing.innerText(), /root-panel-tv\s+1 unmapped folder\. .* free/);
  assert.deepEqual(errors, []);
  console.log('Root folders: list, overlap warning, add and remove verified in both libraries.');
} finally { await browser.close(); }
