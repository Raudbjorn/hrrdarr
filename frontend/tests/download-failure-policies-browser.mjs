// Owned library_ui_fixture only. Clients stay disabled, all reads and writes use the native API.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { navigate } from './workspace.mjs';

const origin = process.env.UI_URL;
const remote = process.env.UI_PROVIDER_ORIGIN;
for (const url of [origin, remote]) assert.equal(new URL(url).hostname, '127.0.0.1');
const browser = await launchChromium();
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(20000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const api = async (method, path, data, status = 200) => {
    const response = await page.request[method](origin + '/api/v1/' + path, {data, timeout: 15000});
    assert.equal(response.status(), status, await response.text());
    return response.json();
  };
  const editor = page.getByRole('article', {name: 'Provider editor'});
  const list = page.getByRole('complementary', {name: 'Saved providers'});
  const group = scope => editor.getByRole('group', {name: scope + ' failures', exact: true});
  const button = (scope, label) => group(scope).getByRole('button', {name: label, exact: true});
  for (const implementation of ['sabnzbd', 'nzbget']) {
    const settings = {implementation, endpoint: remote + '/' + implementation,
      tv: {category: 'television'}, movies: {category: 'films'}};
    const input = {name: 'Policies ' + implementation, settings, enabled: false, priority: 1};
    const provider = await api('post', 'providers', input, 201);
    const policy = media => api('get', 'download-processing/failure-policies/' + provider.id + '/' + media);
    const open = async states => {
      await page.goto(origin);
      await navigate(page, 'Providers');
      await list.getByRole('button', {name: new RegExp('^' + provider.name + ' ')}).click();
      await editor.getByRole('heading', {name: provider.name, exact: true}).waitFor();
      for (const scope of ['TV', 'Movie']) {
        await group(scope).getByText('No confirmed failures recorded.').waitFor();
        await button(scope, 'Automatic replacement ' + states[scope][0]).waitFor();
        await button(scope, 'Blocklist title ' + states[scope][1]).waitFor();
      }
    };
    await open({TV: ['on', 'on'], Movie: ['on', 'on']});
    for (const [scope, label] of [['TV', 'Automatic replacement'], ['Movie', 'Blocklist title']]) {
      let prompt;
      page.once('dialog', async dialog => {
        prompt = dialog.message();
        await dialog.accept();
      });
      await button(scope, label + ' on').click();
      await button(scope, label + ' off').waitFor();
      assert.ok(prompt.includes(provider.name) && prompt.includes(scope === 'Movie' ? 'movie' : 'TV'));
    }
    const expected = (retry, blocklist) => ({provider_revision: provider.revision, revision: 1, retry, blocklist});
    assert.deepEqual(await policy('tv'), expected(false, true));
    assert.deepEqual(await policy('movies'), expected(true, false));
    // Saved choices survive an edit to the client. A tab with the old revision still cannot save.
    const edited = await api('put', 'providers/' + provider.id, {...input, revision: provider.revision, priority: 2});
    assert.equal(edited.revision, provider.revision + 1);
    page.once('dialog', dialog => dialog.accept());
    await button('TV', 'Blocklist title on').click();
    await group('TV').getByRole('alert').filter({hasText: 'Reload failure settings'}).waitFor();
    await open({TV: ['off', 'on'], Movie: ['on', 'off']});
    assert.deepEqual(await policy('tv'), {...expected(false, true), provider_revision: edited.revision});
    assert.deepEqual(await policy('movies'), {...expected(true, false), provider_revision: edited.revision});
  }
  assert.deepEqual(errors, []);
  console.log('PASS SABnzbd and NZBGet TV and movie failure permissions, stale edits and choices kept across client edits');
} finally {
  await browser.close();
}
