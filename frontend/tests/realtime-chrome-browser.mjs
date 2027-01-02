// Owned installed server, real authenticated hubs and UI settings. Seed live changes
// locally and control workspace counts, catalogue and library reads for repeatability.
import assert from 'node:assert/strict';
import { DatabaseSync } from 'node:sqlite';
import { randomBytes } from 'node:crypto';
import { cp, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import axe from 'axe-core';
import { withInstalledServer } from './installed-loopback.mjs';
import { launchChromium } from './playwright.mjs';

process.umask(0o077);
const root = await mkdtemp(join(tmpdir(), 'hrr-chrome-'));
const executable = join(root, 'hrrdarr'), database = join(root, 'chrome.db');
const secret = () => randomBytes(32).toString('hex');
const key = secret();
let phase = 'prepare';
async function exercise(page, origin) {
  page.setDefaultTimeout(8000);
  const errors = [], live = new Set();
  page.on('pageerror', e => errors.push(e.name));
  page.on('websocket', socket => {
    socket.on('framereceived', ({payload}) => {
      if (payload.includes('receiveMessage')) live.add(new URL(socket.url()).pathname);
    });
  });
  await page.addInitScript({content: axe.source});
  await page.addInitScript(() => {
    window.hubs = {};
    window.WebSocket = class extends WebSocket {
      constructor(url, protocols) {
        super(url, protocols);
        window.hubs[new URL(url).pathname] = this;
      }
    };
  });
  let counts = { downloads: 1, health_issues: 2 };
  await page.route('**/api/v1/workspace-counts', route => route.fulfill({json:counts}));
  const items = [1,2].map(id => ({
    id, title:'Test ' + id, media_type:'movies', year:2024, tag_ids:[], monitored:true,
    path:'/library/' + id, poster:'/api/v1/poster/' + id, settings:{quality_profile_id:null},
    statistics:{file_count:1, size_on_disk:100, known_size_file_count:1},
  }));
  await page.route('**/api/v1/movies?*', route => route.fulfill({json:{items, total:2, offset:0, limit:25}}));
  await page.route(/\/api\/v1\/movies\/[12]$/, route => route.fulfill({json:items.at(Number(route.request().url().at(-1))-1)}));
  await page.route('**/api/v1/poster/*', route => route.fulfill({contentType:'image/svg+xml',body:'<svg xmlns="http://www.w3.org/2000/svg" width="30" height="40"/>'}));
  await page.route('**/api/v1/tv/series/lookup?*', route => route.fulfill({json:[]}));
  const button = name => page.getByRole('button',{name,exact:true});
  async function audit(selector) {
    const failures = await page.evaluate(async selector => {
      const report = await axe.run(document.querySelector(selector), {runOnly:['color-contrast','aria-valid-attr-value','aria-allowed-attr','button-name','aria-dialog-name']});
      return report.violations.map(v => [v.id, v.nodes.map(n => n.target)]);
    },selector);
    assert.deepEqual(failures,[]);
  }
  phase = 'create administrator';
  await page.goto(origin + '/#/settings/ui');
  await page.getByLabel('Setup token').fill((await readFile(database+'.setup','utf8')).trim());
  await page.getByLabel('Administrator username').fill('owner');
  await page.getByLabel('New password',{exact:true}).fill(secret());
  await button('Create administrator').click();
  await button('Sign out').waitFor();
  phase = 'connect both hubs';
  await page.locator('#workspace-Queue').getByText('1',{exact:true}).waitFor();
  for (let i=0; i<50 && live.size<2; i++) await new Promise(resolve=>setTimeout(resolve,100));
  assert.deepEqual([...live].sort(),['/radarr/signalr/messages','/sonarr/signalr/messages']);
  phase = 'broadcast queue and health';
  counts = {downloads:8,health_issues:3};
  const db = new DatabaseSync(database,{timeout:3000});
  try {
    db.exec("INSERT INTO live_changes(scope,entity,action) VALUES ('tv','queue','sync'),('movies','health','sync')");
  } finally { db.close(); }
  await page.locator('#workspace-Queue').getByText('8',{exact:true}).waitFor();
  await page.locator('#workspace-Health').getByText('3',{exact:true}).waitFor();
  phase = 'simulated command frames and real reconnection';
  await page.evaluate(() => {
    for (const hub of Object.values(window.hubs)) {
      const resource = {id:1, name:'RssSync', status:'running'};
      const frame = {type:1,target:'receiveMessage',arguments:[{name:'command',body:{action:'updated',resource}}]};
      hub.dispatchEvent(new MessageEvent('message',{data:JSON.stringify(frame)+'\x1e'}));
    }
  });
  const messages = page.locator('.messages[aria-live=polite]');
  await messages.getByText(/TV · RSS Sync/).waitFor();
  await messages.getByText(/Movies · RSS Sync/).waitFor();
  await audit('.messages');
  live.delete('/radarr/signalr/messages');
  await page.evaluate(() => window.hubs['/radarr/signalr/messages'].close());
  for (let i=0; i<50 && live.size<2; i++) await new Promise(resolve=>setTimeout(resolve,100));
  assert.equal(live.size,2);
  phase = 'save shortcut';
  const contrast = page.getByLabel('Show high-contrast Calendar labels for movies');
  await contrast.check();
  // The focused form must not borrow a save action from another form in the section.
  assert.equal(await page.evaluate(() => {
    const section = document.createElement('section');
    section.innerHTML = '<form><input></form><form><button type="button" aria-keyshortcuts="Control+s Meta+s">Save</button></form>';
    document.querySelector('main').append(section);
    let saved = false;
    section.querySelector('button').onclick = () => { saved = true; };
    section.querySelector('input').dispatchEvent(new KeyboardEvent('keydown',{key:'s',ctrlKey:true,bubbles:true}));
    section.remove();
    return saved;
  }), false);
  await contrast.press('Control+s');
  await page.getByText('Library preferences saved.').waitFor();
  await page.locator('.color-impaired').waitFor();
  await audit('nav[aria-label="Workspace"]');
  phase = 'modal trap, Escape, restoration and Enter';
  await contrast.uncheck();
  const reload = button('Reload UI settings');
  await reload.click();
  const modal = page.locator('dialog[open]:has(#confirm-title)');
  await modal.waitFor();
  await audit('dialog[open]');
  for (const key of ['Tab','Tab','Tab','Shift+Tab']) {
    await page.keyboard.press(key);
    assert.ok(await modal.evaluate(el=>el.contains(document.activeElement)));
  }
  await page.keyboard.press('Escape');
  assert.ok(await reload.evaluate(el=>el===document.activeElement));
  assert.equal(await contrast.isChecked(),false);
  await reload.click();
  await modal.waitFor();
  await page.keyboard.press('Enter');
  await page.getByText('Library preferences reloaded.').waitFor();
  assert.equal(await contrast.isChecked(),true);
  phase = 'inline search and navigation';
  await page.keyboard.press('Control+End');
  assert.ok(await page.evaluate(()=>scrollY>0));
  await page.keyboard.press('Control+Home');
  assert.equal(await page.evaluate(()=>scrollY),0);
  await page.keyboard.press('s');
  const search = page.getByRole('combobox',{name:'Quick search'});
  assert.ok(await search.evaluate(el=>el===document.activeElement));
  await search.fill('Test');
  await page.locator('#quick-results img').first().waitFor();
  await audit('.quick');
  await search.press('ArrowDown');
  await search.press('Enter');
  await page.waitForURL('**/#/movies/2');
  await page.locator('.index-footer').waitFor();
  await page.locator('main').focus();
  await page.keyboard.press('[');
  await page.waitForURL('**/#/movies/1');
  await page.keyboard.press(']');
  await page.waitForURL('**/#/movies/2');
  phase = 'library contrast in both themes';
  for (const theme of ['light','dark']) {
    await page.evaluate(theme=>document.documentElement.dataset.theme=theme,theme);
    await audit('.index-footer');
    await audit('nav[aria-label="Workspace"]');
  }
  phase = 'statistics chart contrast and patterns';
  const groups = items.map(({id,title})=>({id,name:title,titles:1,files:1,bytes:100}));
  await page.route('**/api/v1/movies/statistics', route => route.fulfill({json:{
    media_type:'movies',titles:2,monitored:1,episodes:null,files:2,bytes:200,
    statuses:groups,profiles:groups,qualities:groups,roots:[],tags:[],series_types:[],
  }}));
  await page.goto(origin+'/#/statistics');
  await page.locator('.chart-symbol').first().waitFor();
  const bar = page.locator('.bar-fill[data-pattern="diagonal"]').first();
  assert.match(await bar.evaluate(el=>getComputedStyle(el).backgroundImage),/gradient/);
  for (const theme of ['light','dark']) {
    await page.evaluate(theme=>document.documentElement.dataset.theme=theme,theme);
    await audit('.charts-grid');
  }
  phase = 'Add New';
  await search.fill('Test');
  await page.getByRole('option',{name:/Add New · TV/}).click();
  await page.waitForURL('**/#/add/tv');
  phase = 'stale discard after newer navigation';
  await button('Close add form').click();
  await modal.waitFor();
  await page.evaluate(() => { location.hash = '#/settings/ui'; });
  await contrast.waitFor();
  await modal.locator('button').last().click();
  await modal.waitFor({state:'hidden'});
  assert.equal(new URL(page.url()).hash,'#/settings/ui');

  // Hold one read across live updates. Admit one follow-up after the snapshot is published.
  for (const [path, topic, pattern] of [
    ['activity/queue','command','**/api/v1/search/commands?*'],
    ['wanted/missing','wanted/missing','**/api/v1/tv/wanted/missing?*'],
  ]) {
    phase = 'coalesce ' + topic;
    const held = Promise.withResolvers(), first = Promise.withResolvers(), next = Promise.withResolvers();
    let count = 0;
    await page.route(pattern, async route => {
      if (++count === 1) { first.resolve(); await held.promise; }
      else next.resolve();
      await route.continue();
    });
    const received = async promise => {
      let timer;
      try { await Promise.race([promise, new Promise((_,reject) => { timer = setTimeout(() => reject(Error('missing request')),8000); })]); }
      finally { clearTimeout(timer); }
    };
    await page.goto(origin+'/#/'+path);
    await received(first.promise);
    await page.evaluate(topic => {
      const frame = {type:1,target:'receiveMessage',arguments:[{name:topic,body:{action:'sync'}}]};
      window.hubs['/sonarr/signalr/messages'].dispatchEvent(new MessageEvent('message',{data:JSON.stringify(frame)+'\x1e'}));
    },topic);
    await page.waitForTimeout(250);
    assert.equal(count,1);
    held.resolve();
    await received(next.promise);
    if (topic === 'wanted/missing') {
      await button('Reload list').waitFor();
      await page.waitForFunction(() => document.querySelector('table[aria-busy="false"]'));
      const resumed = page.waitForRequest(pattern);
      await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
      await resumed;
    }
  }
  assert.deepEqual(errors,[]);
}
try {
  await cp(process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/debug/hrrdarr',import.meta.url),executable);
  await cp(new URL('../dist/',import.meta.url),join(root,'web'),{recursive:true});
  await withInstalledServer({root,executable,database,key,inspect(){}}, async origin => {
    const browser = await launchChromium();
    try { await exercise(await browser.newPage(),origin); }
    finally { await browser.close(); }
  });
  console.log('PASS installed dual SignalR, search, shortcuts, confirmations and axe');
} catch (error) {
  console.error('Failed during',phase,error.name,error.stack?.match(/realtime-chrome-browser\.mjs:\d+/)?.[0]);
  if (error.name === 'AssertionError') console.error(error.actual);
  process.exitCode=1;
} finally { await rm(root,{recursive:true,force:true}); }
