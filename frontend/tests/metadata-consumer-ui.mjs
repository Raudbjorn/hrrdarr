import { answerConfirm } from './playwright.mjs';
// Shared assertions for both the installed-server test and browser-boundary mock.
import assert from 'node:assert/strict';
import { navigate } from './workspace.mjs';

export async function exportMetadata(page, item, writer = item.category === 'tv' ? 'plex' : 'mediabrowser') {
  const tv = item.category === 'tv';
  const labels = {
    plex: 'Plex',
    mediabrowser: 'Media Browser',
    wdtv: 'WDTV',
    kodi: 'Kodi',
    roksbox: 'Roksbox',
  };
  const base = '/api/v1/' + item.category + '/metadata-consumers/' + writer;
  await navigate(page, 'Metadata');
  await page.waitForURL('**/#/settings/metadata');
  const panel = page.getByRole('region', { name: 'Metadata files' });
  const button = (name) => panel.getByRole('button', { name, exact: true });
  const label = (name) => panel.getByLabel(name, { exact: true });
  const scope = button(tv ? 'TV' : 'Movies');
  if ((await scope.getAttribute('aria-pressed')) !== 'true') await scope.click();
  const selectWriter = button(labels[writer]);
  if ((await selectWriter.getAttribute('aria-pressed')) !== 'true') await selectWriter.click();
  await panel.getByRole('heading', { name: labels[writer] + (tv ? ' for TV' : ' for movies') }).waitFor();
  await label('Enable writer').check();
  if (writer === 'plex') await label('Include episode mappings').check();
  else assert.equal(await label('Include episode mappings').count(), 0);
  async function discardResponse(path, method, submit, expected) {
    const blocksUnload = () => page.evaluate(() => !window.dispatchEvent(new Event('beforeunload', { cancelable: true })));
    let guarded;
    let writes = 0,
      response;
    const pattern = '**' + path;
    await page.route(pattern, async (route) => {
      if (route.request().method() !== method) return route.fallback();
      writes++;
      guarded = await blocksUnload();
      response = await route.fetch();
      return route.abort('failed');
    });
    await submit.click();
    await button('Check metadata outcome').waitFor();
    assert.ok(response.ok());
    assert.equal(guarded, true, 'in-flight metadata write');
    assert.equal(await blocksUnload(), true, 'unknown metadata write outcome');
    assert.equal(await submit.isDisabled(), true);
    await navigate(page, 'Settings');
    await navigate(page, 'Metadata');
    await button('Check metadata outcome').click();
    await panel.getByText(expected, { exact: true }).waitFor();
    assert.equal(writes, 1);
    await page.unroute(pattern);
  }
  await discardResponse(base, 'PUT', button('Save metadata settings'), 'Matching settings found.');
  await panel.getByRole('combobox', { name: 'Library title', exact: true }).selectOption(String(item.id));
  await panel
    .getByRole('combobox', { name: 'Parent library root', exact: true })
    .selectOption({ label: item.root });
  if (writer === 'kodi') {
    await button('Preview metadata file').click();
    await panel.getByRole('heading', { name: tv ? 'tvshow.nfo' : 'movie.nfo', exact: true }).waitFor();
  }
  if (tv && writer !== 'plex') {
    const select = panel.getByRole('combobox', { name: 'Export episode', exact: true });
    if (writer !== 'kodi') assert.ok(await button('Preview metadata file').isDisabled());
    await select.selectOption({ index: 1 });
  }
  if (!tv && writer === 'kodi') await label('Use movie filename for the NFO').check();
  if (writer === 'kodi')
    assert.equal(
      await button('Create metadata file').count(),
      0,
      'Changing the output must invalidate the prior preview',
    );
  await button('Preview metadata file').click();
  const output = panel.locator('pre');
  await output.waitFor();
  const name = await panel.getByRole('heading', { level: 3 }).textContent();
  assert.ok(
    name &&
      !name.includes('\\') &&
      name.split('/').every((segment) => segment && segment !== '.' && segment !== '..'),
  );
  if (writer === 'plex' || writer === 'mediabrowser') assert.equal(name, tv ? '.plexmatch' : 'movie.xml');
  else assert.ok(name.endsWith(writer === 'kodi' ? '.nfo' : '.xml'));
  const content = await output.textContent();
  assert.ok(content.length > 0);
  const create = button('Create metadata file');
  await create.click();
  await answerConfirm(page, false);
  await create.waitFor();
  await Promise.all([discardResponse(base + '/write', 'POST', create, 'Matching file found.'), answerConfirm(page)]);
  await button('Preview metadata file').click();
  await panel.getByText('Matching file already present.', { exact: true }).waitFor();
  assert.equal(await output.textContent(), content);
  assert.equal(await create.count(), 0);
  return { name, content };
}
