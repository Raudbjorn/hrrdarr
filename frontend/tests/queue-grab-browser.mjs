import { answerConfirm, watchConfirms } from './playwright.mjs';
// Installed app shell and session with scoped queue fixtures.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { cp, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { withInstalledServer } from './installed-loopback.mjs';
import { launchChromium } from './playwright.mjs';

process.umask(0o077);
const root = await mkdtemp(join(tmpdir(), 'hrr-queue-grab-'));
const executable = join(root, 'hrrdarr');
const database = join(root, 'scratch.db');
const key = randomBytes(32).toString('hex');
let browser;
let phase = 'prepare isolated installation';
try {
  await cp(process.env.HRRDARR_TEST_BINARY ?? new URL('../../target/release/hrrdarr', import.meta.url), executable);
  await cp(new URL('../dist/', import.meta.url), join(root, 'web'), { recursive: true });
  process.env.TMPDIR = root;
  browser = await launchChromium();
  await withInstalledServer({ root, executable, database, key, inspect() {} }, async origin => {
    phase = 'local administrator setup';
    const context = await browser.newContext({ viewport: { width: 390, height: 844 }, serviceWorkers: 'block' });
    const page = await context.newPage();
    page.setDefaultTimeout(20_000);
    const errors = [];
    page.on('pageerror', () => errors.push('page'));
    await page.route('**/*', route => {
      if (new URL(route.request().url()).origin === origin) return route.continue();
      errors.push('external');
      return route.abort();
    });
    const calls = [];
    const requested = new Set();
    const fixture = (domain, n) => {
      const id = '01000000-0000-4000-8000-00000000000' + n;
      return { id, status: 'pending', title: domain + ' release ' + n, client_attempts: [], attempts: 0,
        error_code: null, reasons: ['configured_delay'], origin: { kind: n === 3 ? 'search' : 'rss' },
        target: { media_type: domain, episode_ids: [n] }, source: { media_type: domain },
        queue_grab_requested: requested.has(id) };
    };
    await page.route('**/api/v1/rss/candidates?**', route => {
      const query = new URL(route.request().url()).searchParams;
      if (query.get('status') !== 'pending') return route.fallback();
      const items = [1, 2, 3].map(n => fixture(query.get('media_type'), n));
      return route.fulfill({ json: { items, total: items.length, offset: 0, limit: 25 } });
    });
    await page.route('**/api/v1/*/queue/grab/*', route => {
      const request = route.request();
      const path = new URL(request.url()).pathname;
      if (request.method() !== 'POST' || !request.headers()['x-csrf-token']) errors.push('missing authenticated POST');
      const ids = path.endsWith('/bulk') ? request.postDataJSON().ids : [path.split('/').pop()];
      calls.push({ path, ids });
      if (path.includes('/movies/')) return route.fulfill({ status: 503, json: {} });
      for (const id of ids) requested.add(id);
      return route.fulfill({ status: 202, json: ids.length });
    });
    const provider = '01000000-0000-4000-8000-000000000011';
    const command_id = '01000000-0000-4000-8000-000000000012';
    const target = {provider_id:provider,media_type:'tv'};
    const writes = [];
    await page.route('**/api/v1/providers?enabled_clients=true**',route => route.fulfill({json:{items:[{id:provider,revision:2,name:'Station',enabled:true,settings:{tv:{},movies:null}}],total:1,limit:4,offset:0}}));
    await page.route('**/api/v1/queue?**', route => route.fulfill({json:{target,provider_revision:2,command_id,observed_at:1,offset:0,total:3,limit:25,
      items:[1,2,3].map(n=>({download:{domain:'tv',name:'Station '+n,hash:String(n).repeat(40),completed:true,status:'completed',category:'tv'},
        receipt_id:n===3 ? null : fixture('tv',n).id,association:n===3 ? null : {media_type:'episode',id:n},client_actions:['remove_keep'],import_reasons:[],processing:null}))}}));
    for(const path of ['tv/queue/remove-pending','download-processing','queue/remove','queue/*/control']) {
      await page.route('**/api/v1/'+path,route=>{
        const request=route.request();
        if (request.method()!=='POST' || !request.headers()['x-csrf-token']) errors.push('missing authenticated write');
        const data=request.postDataJSON();
        writes.push(data);
        return route.fulfill({json:data.ids ? data.ids.length : data.receipt_ids ? [] : {action:data.action,status:'pending'}});
      });
    }
    await page.goto(origin + '/#/activity/queue');
    const button = name => page.getByRole('button', { name, exact: true });
    const field = name => page.getByLabel(name, { exact: true });
    await field('Setup token').fill((await readFile(database + '.setup', 'utf8')).trim());
    await field('Administrator username').fill('fixture');
    await field('New password').fill(randomBytes(24).toString('hex'));
    await button('Create administrator').click();
    await button('Sign out').waitFor();

    phase = 'decline a single grab';
    const tv = page.getByRole('region', { name: 'TV pending releases' });
    const movies = page.getByRole('region', { name: 'Movie pending releases' });
    await tv.getByText('tv release 3').waitFor();
    assert.equal(await tv.getByRole('checkbox').count(), 2);
    await tv.getByRole('button', { name: 'Grab now' }).first().click();
    await answerConfirm(page, false);
    assert.deepEqual(calls, []);

    phase = 'block delayed releases';
    void watchConfirms(page);
    await tv.getByLabel('tv release 1').check();
    await tv.getByLabel('tv release 2').check();
    await tv.getByRole('button', {name:'Remove and blocklist selected'}).click();
    await tv.getByText(/Removed 2 pending/).waitFor();
    const ids = [fixture('tv',1).id,fixture('tv',2).id];
    assert.deepEqual(writes.shift(), {ids,blocklist:true});
    phase = 'import selected receipts';
    const select = n => page.getByRole('checkbox',{name:'Station '+n}).check();
    await select(1); await select(2);
    await button('Import selected').click();
    await page.getByText(/2 of 2 requests accepted/).waitFor();
    assert.deepEqual(writes.shift(), {...target,provider_revision:2,receipt_ids:ids});
    phase = 'remove mixed jobs';
    await select(1); await select(3);
    assert.equal(await button('Import selected').isDisabled(),true);
    await button('Remove selected and keep files').click();
    await button('Remove selected and keep files').waitFor({state:'hidden'});
    const body={target,command_id,provider_revision:2,action:'remove_keep'};
    assert.deepEqual(writes.splice(0),[{...body,blocklist:false},{...body,hash:'3'.repeat(40)}]);
    phase = 'untracked import preserves the path and recovery identity on timeout';
    await page.route('**/api/v1/tv/downloaded-scan-commands',route=>{
      writes.push(route.request().postDataJSON());
      return route.fulfill({status:503,json:{}});
    });
    await select(3);
    await page.getByLabel('Local file or folder for Station 3').fill('/downloads/Station 3');
    await button('Import selected').click();
    await page.getByText(/Its admission was not confirmed/).waitFor();
    const scan = writes.shift();
    assert.deepEqual(scan,{id:scan.id,path:'/downloads/Station 3',mode:'copy',priority:'normal'});
    const saved = await page.evaluate(()=>JSON.parse(localStorage.getItem('hrrdarr.downloaded-scan.pending.v1')));
    assert.deepEqual(saved.entries,[{domain:'tv',input:scan}]);
    phase = 'submit selected TV releases and reread receipt state';
    await tv.getByLabel('tv release 1').check();
    await tv.getByLabel('tv release 2').check();
    await tv.getByRole('button', { name: 'Grab selected (2)' }).click();
    await tv.getByText(/Requested 2/).waitFor();
    assert.equal(await tv.getByRole('checkbox').count(), 0);
    assert.deepEqual(calls, [{ path: '/api/v1/tv/queue/grab/bulk', ids: [fixture('tv', 1).id, fixture('tv', 2).id] }]);

    phase = 'unknown movie grab outcome';
    await movies.getByRole('button', { name: 'Grab now' }).first().click();
    await movies.getByText(/may have committed/).waitFor();
    assert.equal(await movies.getByRole('checkbox').count(), 0);
    assert.equal(calls.length, 2);
    assert.equal(calls[1].path, '/api/v1/movies/queue/grab/' + fixture('movies', 1).id);
    assert.deepEqual(errors, []);
    await context.close();
  });
  console.log('Queue grab confirmation, scoped batch, readback and uncertain response passed.');
} catch {
  // Raw Playwright errors can contain the one-use operator setup form.
  throw Error('Queue grab browser fixture failed during ' + phase);
} finally {
  await browser?.close();
  await rm(root, { recursive: true, force: true });
}
