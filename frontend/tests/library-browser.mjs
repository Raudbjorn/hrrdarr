import { watchConfirms } from './playwright.mjs';
// Opt-in real browser regression. Requires the owned library_ui_fixture and Vite proxy.
import assert from 'node:assert/strict';
import { navigate } from './workspace.mjs';
import { readFile, stat } from 'node:fs/promises';
const { launchChromium } = await import('./playwright.mjs');
const origin = process.env.UI_URL;
const scratch = process.env.UI_SCRATCH;
assert.ok(origin && scratch, 'Set UI_URL and UI_SCRATCH from your owned fixture');
assert.equal(new URL(origin).hostname, '127.0.0.1');
const browser = await launchChromium();
const page = await browser.newPage();
const libraryType = page.getByRole('navigation', {name:'Library type', exact:true});
page.setDefaultTimeout(10000);
void watchConfirms(page);
const errors = [];
page.on('pageerror', error => errors.push(error.message));
// This Playwright version treats an async waitForFunction predicate as a truthy
// Promise even when it resolves false. Await native reads explicitly and bound time.
async function waitForCommand(route, id, status, recordsRemoved) {
  const deadline=Date.now()+10000;
  let last;
  while(Date.now()<deadline){
    const response=await page.request.get(`${origin}${route}/${id}`,{timeout:Math.max(1,deadline-Date.now())});
    assert.equal(response.status(),200);
    last=await response.json();assert.equal(last.id,id);
    if(last.status===status&&(recordsRemoved===undefined||last.records_removed===recordsRemoved))return last;
    await new Promise(resolve=>setTimeout(resolve,100));
  }
  assert.fail(`Command ${id} did not reach ${status}: ${JSON.stringify(last)}`);
}
async function submit(button, pathname, status = 201) {
  const [response] = await Promise.all([
    page.waitForResponse(r => r.request().method() === 'POST' && new URL(r.url()).pathname === pathname),
    button.click(),
  ]);
  assert.equal(response.status(), status, await response.text());
  return response.json();
}

async function webProfile(domain, reviewOnly = false) {
  await navigate(page, 'Profiles');
  await page.getByRole('navigation',{name:'Profile sections'}).getByRole('button',{name:'Quality profiles'}).click();
  const panel = page.getByRole('region',{name:'Quality profiles',exact:true});
  await panel.getByRole('button',{name:domain === 'tv' ? 'TV' : 'Movies',exact:true}).click();
  await panel.getByRole('button',{name:'New profile',exact:true}).click();
  await panel.getByLabel('Profile name',{exact:true}).fill(`Browser ${domain} ${reviewOnly ? 'review' : 'WEB'}`);
  for (const quality of reviewOnly ? ['WEBDL-1080p'] : ['WEBDL-720p','WEBDL-1080p']) {
    await panel.getByLabel(`Allow ${quality}`,{exact:true}).check();
    if (!reviewOnly) await panel.getByLabel(`${quality} minimum size`,{exact:true}).fill('0');
  }
  await panel.getByLabel('Quality cutoff',{exact:true}).selectOption({label:'WEB 1080p'});
  await panel.getByLabel('Allow upgrades',{exact:true}).check();
  if (domain === 'movies') await panel.getByLabel('Movie language').selectOption({label:'Original'});
  const profile = await submit(panel.getByRole('button',{name:'Save profile',exact:true}), `/api/v1/${domain}/quality-profiles`);
  await panel.getByText('Profile saved.',{exact:true}).waitFor();
  return profile;
}

async function add(domain, title, path, setup, query = 'Fixture', create = false) {
  const tv = domain === 'tv';
  const collection = tv ? '/api/v1/tv/series' : '/api/v1/movies';
  const lookup = `${collection}/lookup`;
  const profile = setup?.profile ?? await webProfile(domain);
  await navigate(page, 'Library');
  await libraryType.getByRole('button',{name:tv ? 'TV' : 'Movies',exact:true}).click();
  await page.getByRole('button', {name:tv ? 'Add series' : 'Add movie',exact:true}).click();
  await page.getByLabel('Search catalogue').fill(query);
  await page.getByRole('button', {name:'Search', exact:true}).click();
  await page.getByRole('button', {name:new RegExp(title+' .*')} ).click();
  const directory = page.getByLabel('Existing library directory',{exact:true});
  const save = page.getByRole('button', {name:'Add to library',exact:true});
  // Saving the download mapping re-registers the roots, so their IDs may be newer than the setup's.
  let root = setup && (await (await page.request.get(`${origin}/api/v1/${domain}/root-folders`)).json()).items.find(item => item.path === setup.root.path);
  if (!root) {
    await page.getByLabel('Library root path',{exact:true}).fill(scratch);
    root = await submit(page.getByRole('button',{name:'Save library root',exact:true}), `/api/v1/${domain}/root-folders`);
    assert.equal(root.media_type, domain);
    assert.equal(root.path, scratch);
  }
  const roots = page.getByRole('combobox',{name:'Library root',exact:true});
  if (await roots.inputValue() !== String(root.id)) await roots.selectOption(String(root.id));
  await page.getByRole('combobox',{name:'Quality profile for new title',exact:true}).selectOption(String(profile.id));
  await page.getByLabel('Monitor new title',{exact:true}).check();
  if (tv) {
    const preset = page.getByRole('combobox', {name:'Episode monitoring',exact:true});
    assert.equal(await preset.locator('option:checked').innerText(), 'All regular episodes, no specials (default)');
    assert.equal(await preset.locator('option[value=monitor_specials]').count(), 1);
  }
  const createFolder = page.getByLabel('Create folder if missing',{exact:true});
  await createFolder.setChecked(create);
  if (create) await assert.rejects(stat(path), {code:'ENOENT'});
  if (!setup && tv) {
    const missing = `${scratch}/missing-series`;
    await directory.fill(missing);
    const rejected = await submit(save,lookup,422);
    assert.equal(rejected.error.code, 'library_folder_missing');
    await page.getByRole('alert').filter({hasText:rejected.error.message}).waitFor();
    await assert.rejects(stat(missing), {code:'ENOENT'});
    assert.equal((await (await page.request.get(`${origin}${collection}`)).json()).total, 0);
  }
  await directory.fill(path);
  if (!setup) {
    // TV is offline before delivery. For movies only the successful response is lost.
    let writes = 0;
    await page.route(`**${lookup}`, async route => {
      writes++;
      if (!tv) assert.equal((await route.fetch()).status(), 201);
      await route.abort('internetdisconnected');
    });
    await save.click();
    await page.getByRole('alert').filter({hasText:'Add outcome unknown.'}).waitFor();
    assert.equal(await save.isDisabled(), true);
    await page.getByRole('button',{name:'Check creation outcome',exact:true}).click();
    await page.getByRole('status').filter({hasText:tv ? 'No matching library item found.' : 'Existing library item loaded.'}).waitFor();
    assert.equal(writes, 1, 'Checking an uncertain add must not replay it');
    await page.unroute(`**${lookup}`);
    if (tv) assert.equal(await directory.inputValue(), path, 'Offline reconciliation must retain the chosen directory');
  }
  if (setup || tv) await submit(save,lookup);
  const detail = page.getByRole('article',{name:'Library detail'});
  await detail.getByRole('heading',{name:title,exact:true}).waitFor();
  const result = await page.request.get(`${origin}${collection}?${new URLSearchParams({path})}`);
  assert.equal(result.status(), 200);
  const records = await result.json();
  assert.equal(records.total, 1);
  const [item] = records.items;
  assert.equal(item.media_type, domain);
  assert.equal(item.title, title);
  assert.equal(item.path, path);
  assert.equal(item.settings.quality_profile_id, profile.id);
  assert.equal(item.monitored, true);
  assert.ok((await stat(path)).isDirectory());
  const hash = `#/${tv ? 'tv/series' : 'movies'}/${item.id}`;
  assert.equal(new URL(page.url()).hash, hash);
  if (!setup) {
    // Exercise broken local artwork and absent artwork on the same real library records.
    const listing = url => url.pathname === collection && url.searchParams.has('offset');
    const missing = '/api/v1/fixture-missing-poster.jpg';
    await page.route(listing, async route => {
      const response = await route.fetch();
      const json = await response.json();
      for (const row of json.items) row.poster = tv ? missing : null;
      await route.fulfill({response, json});
    });
    await page.route(`**${missing}`, route=>route.fulfill({status:404}));
    await page.reload();
    await detail.getByRole('heading',{name:title,exact:true}).waitFor();
    await detail.getByText(path,{exact:true}).waitFor();
    const panel = page.getByRole('complementary',{name:'Library collection'});
    const table = panel.getByRole('table',{name:tv?'Series':'Movies'});
    const select = panel.getByRole('checkbox',{name:`Select ${title}`,exact:true});
    await table.getByRole('columnheader',{name:'Title'}).waitFor();
    await select.check();
    await panel.getByRole('button',{name:'Posters'}).press('Enter');
    // Library titles are links (#327): they navigate, so new-tab clicks and address copying must work.
    const tile = panel.getByRole('link',{name:new RegExp('^'+title)});
    if (tv) await tile.locator('img[hidden]').waitFor({state:'attached'});
    await tile.getByText(title.slice(0,2).toUpperCase(),{exact:true}).waitFor();
    await tile.getByText(profile.name,{exact:true}).waitFor();
    assert.ok(await select.isChecked());
    await panel.getByRole('button',{name:'Table'}).click();
    await table.waitFor();
    assert.ok(await select.isChecked());
    await select.uncheck();
    await page.unroute(listing);
    await page.unroute(`**${missing}`);
    assert.equal(new URL(page.url()).hash, hash);
    // On narrow screens keyboard users can return without traversing the list or the detail.
    const previous = page.viewportSize();
    await page.setViewportSize({width:390,height:844});
    const back = page.getByRole('link',{name:tv?'Back to series list':'Back to movies list'});
    await back.press('Enter');
    await page.waitForURL(`**/#/${tv?'tv/series':'movies'}`);
    await detail.waitFor({state:'hidden'});
    await table.getByRole('link',{name:new RegExp('^'+title)}).press('Enter');
    await detail.getByRole('heading',{name:title,exact:true}).waitFor();
    assert.equal(new URL(page.url()).hash,hash);
    assert.equal(await page.evaluate(()=>document.activeElement.tagName),'H1');
    await page.keyboard.press('Tab');
    assert.ok(await back.evaluate(el=>document.activeElement===el));
    assert.ok(await detail.evaluate(el=>el.getBoundingClientRect().top<innerHeight));
    assert.ok((await detail.boundingBox()).y<(await table.boundingBox()).y);
    await page.goBack();
    await detail.waitFor({state:'hidden'});
    await page.goForward();
    await detail.getByRole('heading',{name:title,exact:true}).waitFor();
    await page.setViewportSize(previous);
  }
  return {item, profile, root};
}
const manual = page.getByRole('region', {name:'Manual import', exact:true});
async function openManualImport() {
  const closed = page.locator('details:not([open]) > summary').filter({hasText:/^Manual import$/});
  await manual.or(closed).filter({visible:true}).waitFor();
  if (await closed.isVisible()) await closed.click();
}
const manualRow = id => manual.getByRole('article').filter({has:page.getByText(id,{exact:true})});
async function receipt(id) {
  await page.waitForFunction(id => {
    const saved=JSON.parse(localStorage.getItem('hrrdarr.import.collection.v2')||'null');
    return saved?.version===2 && saved.entries.some(entry=>!id || entry.operationId===id);
  },id);
  const saved=await page.evaluate(()=>JSON.parse(localStorage.getItem('hrrdarr.import.collection.v2')));
  assert.equal(saved.version,2);
  if(!id)assert.equal(saved.entries.length,1,'This scenario retains exactly its current import');
  const entry=id?saved.entries.find(value=>value.operationId===id):saved.entries[0];
  assert.ok(entry);assert.equal(Object.hasOwn(entry,'operation'),false,'V2 retains identity, never a cached operation observation');
  return entry;
}
async function actualOperation(entry) {
  const response=await page.request.get(`${origin}/api/v1/imports/${entry.operationId}`);
  assert.equal(response.status(),200);const operation=await response.json();
  assert.equal(operation.id,entry.operationId);assert.deepEqual(operation.target,entry.request.target);
  return operation;
}
async function prepare(source, destination) {
  await openManualImport();
  await manual.getByLabel('Source file', {exact:true}).fill(source);
  await manual.getByLabel('Destination file', {exact:true}).fill(destination);
  await manual.getByRole('button', {name:'Preview import', exact:true}).click();
  const entry=await receipt();
  await manualRow(entry.operationId).getByRole('button', {name:'Execute import', exact:true}).waitFor();
  return entry;
}
async function fillProvider(type, name, endpoint) {
  await page.getByRole('button',{name:'New provider',exact:true}).click();
  const editor = page.getByRole('article',{name:'Provider editor'});
  await editor.getByLabel('Provider type').selectOption(type);
  await editor.getByLabel('Name',{exact:true}).fill(name);
  await editor.getByLabel('Endpoint',{exact:true}).fill(endpoint);
  await editor.getByLabel('TV scope',{exact:true}).check();
  await editor.getByLabel('Movie scope',{exact:true}).check();
  if (type === 'qbittorrent') {
    await editor.getByLabel('TV download category').fill('tv');
    await editor.getByLabel('Movie download category').fill('movies');
  } else {
    await editor.getByLabel('TV categories',{exact:true}).fill('5030');
    await editor.getByLabel('Anime categories',{exact:true}).fill('5070');
    await editor.getByLabel('Movie categories',{exact:true}).fill('2000');
  }
  await editor.getByText('New provider: disabled until saved and enabled.',{exact:true}).waitFor();
  return editor;
}

async function credentials(type, value) {
  const editor = page.getByRole('article',{name:'Provider editor'});
  await editor.getByLabel('Credential action').selectOption('replace');
  if (type === 'qbittorrent') {
    await editor.getByLabel('Username',{exact:true}).fill('fixture-user');
    await editor.getByLabel('Password',{exact:true}).fill(value);
  } else await editor.getByLabel('API key',{exact:true}).fill(value);
}

async function verifyProviders() {
  const providerOrigin=process.env.UI_PROVIDER_ORIGIN;
  assert.ok(providerOrigin,'Set UI_PROVIDER_ORIGIN from the owned fixture');
  assert.equal(new URL(providerOrigin).hostname,'127.0.0.1');
  await page.route('**/api/v1/providers?*', route => route.abort('internetdisconnected'));
  await navigate(page, 'Providers');
  const list=page.getByRole('complementary',{name:'Saved providers'});
  await list.getByRole('alert').waitFor();
  await page.unroute('**/api/v1/providers?*');
  await list.getByRole('button',{name:'Retry providers',exact:true}).click();
  await list.getByText(/No providers yet/).waitFor();
  const editor=page.getByRole('article',{name:'Provider editor'});
  const saved=async(name)=>{const response=await page.request.get(`${origin}/api/v1/providers`);assert.equal(response.status(),200);return (await response.json()).items.find(p=>p.name===name);};
  const save=async()=>{await page.getByRole('button',{name:'Save disabled',exact:true}).click();await page.getByRole('button',{name:'Test saved provider',exact:true}).waitFor();await page.waitForFunction(()=>!Array.from(document.querySelectorAll('button')).find(b=>b.textContent==='Test saved provider')?.disabled);};
  const tested=async(success)=>{await page.getByRole('button',{name:'Test saved provider',exact:true}).click();await editor.getByText(new RegExp('Saved test: '+(success?'success':'failure'))).waitFor();if(success)await editor.getByText(/Tested revision .*tv, movies/).waitFor();};
  for(const type of ['torznab','newznab','qbittorrent']) {
    const name=`Browser ${type}`;
    await fillProvider(type,name,type==='qbittorrent'?providerOrigin:`${providerOrigin}/${type}`);
    if (type === 'torznab') {
      await credentials(type,'fixture-good');
      const categories = editor.getByLabel('Movie categories',{exact:true});
      await categories.fill('2999');
      const rejected = await submit(editor.getByRole('button',{name:'Test draft',exact:true}), '/api/v1/providers/test-draft', 422);
      assert.equal(rejected.error.code, 'unsupported');
      await page.getByRole('alert').filter({hasText:/advertises the selected categories/}).waitFor();
      assert.equal(await saved(name), undefined, 'A failed category probe must not save the draft');
      await categories.fill('2000');
    }
    if (type === 'qbittorrent') {
      await credentials(type,'fixture-good');
      const draft = page.waitForResponse(r => r.request().method() === 'POST' && new URL(r.url()).pathname === '/api/v1/providers/test-draft');
      await editor.getByRole('button',{name:'Test draft',exact:true}).click();
      const probe = await draft;
      assert.equal(probe.status(),200);
      const {source,config} = probe.request().postDataJSON();
      assert.equal(source,null);
      assert.equal(config.enabled,false);
      assert.equal(config.name,name);
      await page.getByText('Draft test passed. No settings were saved or enabled.',{exact:true}).waitFor();
      assert.equal(await saved(name),undefined,'A successful draft test must not create the client');
      assert.ok(await editor.getByLabel('Password',{exact:true}).inputValue() === 'fixture-good','Draft test discarded the unsaved password');
    }
    await credentials(type,'fixture-bad');await save();await tested(false);
    assert.equal(await editor.locator('input[type=password]').count(),0,'Saved secrets must be cleared');
    await credentials(type,'fixture-good');await save();await tested(true);
    await editor.getByText('Saved status: Disabled.',{exact:true}).waitFor();
    const before=await saved(name);assert.equal(before.has_credentials,true);
    assert.equal(before.enabled,false,'A successful saved test must not activate the provider');
    // Independent real API writer adds hidden settings/private bundle to this UI-created record.
    const update={revision:before.revision,name:before.name,enabled:before.enabled,priority:before.priority,settings:before.settings};
    if(type==='qbittorrent'){update.settings.tv.initial_state='forced';update.settings.movies.content_layout='subfolder';}
    else{update.settings.tv.anime_standard_format_search=true;update.settings.movies.remove_year=true;update.credentials={kind:'indexer',api_key:'fixture-good',tv_parameters:[{name:'private_tv',value:'fixture-tv'}],movie_parameters:[{name:'private_movie',value:'fixture-movie'}]};}
    let response=await page.request.put(`${origin}/api/v1/providers/${before.id}`,{data:update});assert.equal(response.status(),200,await response.text());
    const independentlyUpdated = await response.json();
    assert.equal(independentlyUpdated.revision, before.revision + 1);
    await editor.getByText(new RegExp(`^Saved revision ${before.revision}\\.`)).waitFor();
    await page.getByLabel('Priority',{exact:true}).fill('2');
    // Blurring Priority must not remove test results mid-click and move Save away from the pointer.
    const [staleReply] = await Promise.all([
      page.waitForResponse(reply => reply.request().method() === 'PUT' && new URL(reply.url()).pathname === `/api/v1/providers/${before.id}`),
      page.getByRole('button',{name:'Save disabled',exact:true}).click(),
    ]);
    assert.equal(staleReply.request().postDataJSON().revision, before.revision);
    assert.equal(staleReply.status(), 409, 'The stale editor must receive a revision conflict');
    assert.equal((await staleReply.json()).error.code, 'provider_revision_conflict');
    await page.getByRole('alert').filter({hasText:/changed|revision|conflict/i}).waitFor();
    for (const name of ['Save disabled','Save and enable']) assert.equal(await editor.getByRole('button',{name,exact:true}).isDisabled(),true);
    await page.getByRole('button',{name:'Reload saved provider',exact:true}).click();
    await page.getByLabel('Priority',{exact:true}).fill('3');await save();await tested(true);
    const retained=await saved(name);assert.equal(retained.priority,3);assert.deepEqual(retained.settings,update.settings);assert.equal(retained.has_credentials,true);
    if(type!=='qbittorrent') {
      const observations=await (await page.request.get(`${providerOrigin}/fixture-observations`)).json();
      assert.ok(observations.some(v=>v.path===`/${type}`&&v.category==='5030,5070'&&v.private_tv&&!v.private_movie));
      assert.ok(observations.some(v=>v.path===`/${type}`&&v.category==='2000'&&v.private_movie&&!v.private_tv));
    }
    await page.getByLabel('Credential action').selectOption('clear');await save();assert.equal((await saved(name)).has_credentials,false);await tested(false);
    await credentials(type,'fixture-replacement');await save();await tested(true);
    assert.equal((await saved(name)).has_credentials,true);
    assert.doesNotMatch(await page.locator('body').innerText(),/fixture-(good|replacement|bad)|PRIVATE_FIXTURE/);
    assert.doesNotMatch(await page.evaluate(()=>JSON.stringify(localStorage)),/fixture-(good|replacement|bad)|private_tv|private_movie/);
    await page.reload();await navigate(page, 'Providers');
    await page.getByRole('button',{name:new RegExp(name+' ')}).click();
    await editor.getByText(/Saved test: success/).waitFor();
    assert.equal(await editor.locator('input[type=password]').count(),0);
    assert.equal(await page.getByLabel('Priority',{exact:true}).inputValue(),'3');
  }
}

async function activateProvider(name) {
  const editor=page.getByRole('article',{name:'Provider editor'});
  await editor.getByRole('heading',{name,exact:true}).waitFor();
  await editor.getByText('Saved status: Disabled.',{exact:true}).waitFor();
  const update=page.waitForResponse(r=>r.request().method()==='PUT'&&new URL(r.url()).pathname.startsWith('/api/v1/providers/'));
  await editor.getByRole('button',{name:'Save and enable',exact:true}).click();
  assert.equal((await update).status(),200);
  await editor.getByText('Saved status: Enabled.',{exact:true}).waitFor();
  await editor.getByRole('button',{name:'Test saved provider',exact:true}).and(page.locator(':enabled')).waitFor();
  const response=await page.request.get(`${origin}/api/v1/providers`);
  assert.equal(response.status(),200);
  const provider=(await response.json()).items.find(p=>p.name===name);
  assert.equal(provider.enabled,true);
  assert.equal(provider.has_credentials,true,'Activation must retain saved credentials');
  return provider;
}

async function verifyReleaseSearch() {
  await navigate(page, 'Providers');
  await page.getByRole('complementary',{name:'Saved providers'}).getByRole('button',{name:/^Browser torznab /}).click();
  const indexer=await activateProvider('Browser torznab');
  for(const domain of ['tv','movies']){
    const profile=await webProfile(domain,true);
    await navigate(page, 'Library');
    await libraryType.getByRole('button',{name:domain==='tv'?'TV':'Movies',exact:true}).click();
    await page.getByRole('link',{name:new RegExp(`Fixture ${domain==='tv'?'series':'movie'}.*\\b1 file\\b`)}).click();
    await page.getByText('Library settings',{exact:true}).click();
    await page.getByLabel('Quality profile',{exact:true}).selectOption(String(profile.id));
    if(domain==='tv'){await page.getByLabel('Series type',{exact:true}).selectOption('standard');await page.getByLabel('Scene numbering',{exact:true}).selectOption('false');}
    else await page.getByLabel('Minimum availability',{exact:true}).selectOption('released');
    const saved=page.waitForResponse(r=>r.request().method()==='PUT'&&r.url().includes(domain==='tv'?'/api/v1/tv/series/':'/api/v1/movies/'));
    await page.getByRole('button',{name:'Save settings',exact:true}).click();
    assert.equal((await saved).status(),200);
    const collection=domain==='tv'?'/api/v1/tv/series':'/api/v1/movies';
    const item=(await (await page.request.get(`${origin}${collection}`)).json()).items.find(i=>i.title.startsWith('Fixture'));
    assert.equal(item.settings.quality_profile_id,profile.id,'Profile selection must persist through the real library writer');
    await page.reload();await libraryType.getByRole('button',{name:domain==='tv'?'TV':'Movies',exact:true}).click();
    await page.getByRole('link',{name:new RegExp(`Fixture ${domain==='tv'?'series':'movie'}.*\\b1 file\\b`)}).click();
    await page.getByText('Library settings',{exact:true}).click();assert.equal(await page.getByLabel('Quality profile',{exact:true}).inputValue(),String(profile.id));
    const autoSearch = page.waitForResponse(r => r.url().endsWith('/api/v1/search/commands') && r.request().method() === 'POST');
    await page.getByRole('button', { name: domain === 'tv' ? 'Search releases for Second episode' : 'Search movie releases', exact: true }).click();
    const panel = page.getByRole('region', { name: 'Release search', exact: true });
    const searchRes = await autoSearch;
    assert.equal(searchRes.status(), 202);
    const searchCmd = await searchRes.json();
    await waitForCommand('/api/v1/search/commands', searchCmd.id, 'succeeded');
    await panel.getByRole('button', { name: 'Check search status', exact: true }).click();
    await panel.getByText(/1 \/ 1 releases/).waitFor();
    await panel.getByRole('button', { name: 'Open background delay settings', exact: true }).click();
    const delays=page.getByRole('region',{name:'Delay profiles',exact:true});if(await delays.locator('details').getAttribute('open')===null)await delays.getByText('Compatibility minutes and availability',{exact:true}).click();
    await delays.getByLabel('Torrent delay (minutes)').fill('60');await delays.getByLabel('Usenet delay (minutes)').fill('30');
    await delays.getByRole('button',{name:'Save release delays',exact:true}).click();await delays.getByText('Release delay settings saved.',{exact:true}).waitFor();await navigate(page, 'Library');
    assert.deepEqual(await (await page.request.get(`${origin}/api/v1/release-policies/${domain}`)).json(),{torrent_delay_minutes:60,usenet_delay_minutes:30,availability_delay_days:0});
  }
}

async function verifyRss() {
  const providers=(await (await page.request.get(`${origin}/api/v1/providers`)).json()).items;
  const indexer=providers.find(p=>p.name==='Browser torznab'),client=providers.find(p=>p.name==='Browser qbittorrent');
  await navigate(page, 'RSS');
  const panel=page.getByRole('region',{name:'RSS automation'});
  for(const domain of ['tv','movies']){
    await panel.getByLabel('RSS media').selectOption(domain);
    await panel.getByLabel('RSS indexer').selectOption(indexer.id);await panel.getByLabel('RSS download client').selectOption(client.id);
    await panel.getByRole('button',{name:'Save RSS schedule',exact:true}).click();await panel.getByText('RSS schedule saved.',{exact:true}).waitFor();
    const schedules=await (await page.request.get(`${origin}/api/v1/rss/schedules`)).json();
    assert.ok(schedules.some(s=>s.target.media_type===domain&&!s.enabled&&s.interval_seconds===900));
    const created=page.waitForResponse(r=>r.url().endsWith('/api/v1/rss/commands')&&r.request().method()==='POST');
    await panel.getByRole('button',{name:'Run RSS now',exact:true}).click();const response=await created;assert.equal(response.status(),202);const command=await response.json();
    assert.equal(command.target.media_type,domain);await waitForCommand('/api/v1/rss/commands',command.id,'succeeded');
    await panel.getByRole('button',{name:'Check RSS status',exact:true}).click();
    await panel.getByText('1 receipts for '+domain+'.',{exact:true}).waitFor();
    const candidates=await (await page.request.get(`${origin}/api/v1/rss/candidates?media_type=${domain}`)).json();
    assert.equal(candidates.items[0].source.media_type,domain);assert.equal(candidates.items[0].status,'rejected');
  }
  let posts=0;
  await page.route('**/api/v1/rss/commands',async route=>{if(route.request().method()!=='POST')return route.continue();posts++;const response=await route.fetch();assert.equal(response.status(),202);await route.abort('failed');});
  await panel.getByRole('button',{name:'Run RSS now',exact:true}).click();
  await panel.getByRole('alert').filter({hasText:'request may have committed'}).waitFor();
  assert.equal(await panel.getByRole('button',{name:'Run RSS now',exact:true}).isDisabled(),true);assert.equal(posts,1);
  await page.unroute('**/api/v1/rss/commands');await panel.getByRole('button',{name:'Check RSS status',exact:true}).click();
  await panel.getByText('RSS status checked. Inspect recorded commands and receipts before another action.',{exact:true}).waitFor();
}

// This journey uses the whole scratch folder as its library root, so downloads arrive inside it. A
// new mapping there is refused (#317). One saved before the root was added keeps working.
async function mapBesideRoots(domain,expectStatus) {
  const input={host:'127.0.0.1',remote_path:'/remote',local_path:`${scratch}/incoming`};
  const refused=await page.request.post(`${origin}/api/v1/${domain}/remote-path-mappings`,{data:input});
  await expectStatus(refused,422);assert.equal((await refused.json()).error.code,'mapping_local_directory_protected');
  const removed=[];
  for(const scope of ['tv','movies'])for(const root of (await (await page.request.get(`${origin}/api/v1/${scope}/root-folders`)).json()).items){
    await expectStatus(await page.request.delete(`${origin}/api/v1/${scope}/root-folders/${root.id}`),204);removed.push([scope,root.path]);
  }
  await expectStatus(await page.request.post(`${origin}/api/v1/${domain}/remote-path-mappings`,{data:input}),201);
  for(const [scope,path] of removed)await expectStatus(await page.request.post(`${origin}/api/v1/${scope}/root-folders`,{data:{path}}),201);
}
async function verifyDownloadProcessing() {
  const providerOrigin=process.env.UI_PROVIDER_ORIGIN;
  const providers=(await (await page.request.get(`${origin}/api/v1/providers`)).json()).items;
  const template=providers.find(p=>p.name==='Browser qbittorrent'),indexer=providers.find(p=>p.name==='Browser torznab');
  // Use a fresh independent client: earlier Activity intentionally suppressed a movie schedule.
  // Default-flow evidence must not undo that explicit intent or use policy/schedule PUT setup.
  const created=await page.request.post(`${origin}/api/v1/providers`,{data:{name:'Browser default qbittorrent',enabled:true,priority:template.priority,settings:template.settings,credentials:{kind:'username_password',username:'fixture-user',password:'fixture-good'}}});
  assert.equal(created.status(),201,await created.text());const client=await created.json();
  const expectStatus=async(response,status)=>assert.equal(response.status(),status,await response.text());
  const poll=async(read,accept,label)=>{const deadline=Date.now()+90000;let last;while(Date.now()<deadline){last=await read(Math.max(1,deadline-Date.now()));if(accept(last))return last;await new Promise(r=>setTimeout(r,100));}assert.fail(`${label}: ${JSON.stringify(last)}`);};
  const processing=async(domain,timeout=10000)=>(await (await page.request.get(`${origin}/api/v1/download-processing?provider_id=${client.id}&media_type=${domain}`,{timeout})).json()).items;
  await expectStatus(await page.request.post(`${providerOrigin}/fixture-processing`),204);
  await expectStatus(await page.request.post(`${providerOrigin}/fixture-mode?mode=0`),204);
  // A fresh client schedules two initial observations on the same worker as RSS.
  // Confirm both setup effects before starting the separately timed acquisition.
  const deadline=Date.now()+10000;
  const observed=new Set();
  while(Date.now()<deadline && observed.size<2){
    const response=await page.request.get(`${origin}/api/v1/commands?limit=25&offset=0`,{timeout:Math.max(1,deadline-Date.now())});
    assert.equal(response.status(),200);
    for(const command of (await response.json()).items){
      if(command.target.provider_id===client.id && command.status==='succeeded' &&
         command.origin==='automatic' && !command.manual_bypass) observed.add(command.target.media_type);
    }
    if(observed.size<2)await page.waitForTimeout(150);
  }
  assert.deepEqual([...observed].sort(),['movies','tv'],'both inherited refreshes must complete');
  for(const domain of ['tv','movies']) {
    const profileResponse=await page.request.post(`${origin}/api/v1/${domain}/quality-profiles`,{data:{name:`Completed ${domain}`,items:[{kind:'quality',quality_id:1,allowed:true,min_size:0},{kind:'quality',quality_id:3,allowed:true,min_size:0}],policy:{upgrade_allowed:true,cutoff:{kind:'quality',quality_id:3},min_format_score:0,cutoff_format_score:0,min_upgrade_format_score:1,language_id:domain==='movies'?-2:null,format_items:[]}}});
    await expectStatus(profileResponse,201);const profile=await profileResponse.json();
    await expectStatus(await page.request.put(`${origin}${domain==='tv'?'/api/v1/tv/series/1':'/api/v1/movies/1'}`,{data:{monitored:true,quality_profile_id:profile.id,...(domain==='tv'?{series_type:'standard',use_scene_numbering:false,seasons:[{number:1,monitored:true}]}:{minimum_availability:'released'})}}),200);
    await expectStatus(await page.request.put(`${origin}/api/v1/release-policies/${domain}`,{data:{torrent_delay_minutes:0,usenet_delay_minutes:0,availability_delay_days:0}}),200);
    if(domain==='tv')await expectStatus(await page.request.put(`${origin}/api/v1/episodes/2`,{data:{monitored:true}}),200);
    else {
      const old=(await (await page.request.get(`${origin}/api/v1/movies/files?movie_ids=1`)).json()).items[0];
      await expectStatus(await page.request.put(`${origin}/api/v1/movies/files/${old.id}`,{data:{quality:{quality_id:1}}}),200);
    }
    await navigate(page, 'RSS');
    const rss=page.getByRole('region',{name:'RSS automation'});
    await rss.getByLabel('RSS media').selectOption(domain);await rss.getByLabel('RSS indexer').selectOption(indexer.id);await rss.getByLabel('RSS download client').selectOption(client.id);
    const accepted=page.waitForResponse(r=>r.url().endsWith('/api/v1/rss/commands')&&r.request().method()==='POST');
    await rss.getByRole('button',{name:'Run RSS now',exact:true}).click();const response=await accepted;await expectStatus(response,202);await waitForCommand('/api/v1/rss/commands',(await response.json()).id,'succeeded');
    // Keep all candidate decisions in a failed poll: selecting first hid rejection reasons.
    const receipts=await poll(async(timeout)=>(await (await page.request.get(`${origin}/api/v1/rss/candidates?media_type=${domain}`,{timeout})).json()).items,items=>items.some(r=>r.status==='observed'&&r.source.client_id===client.id),`observed ${domain} receipt`);
    const receipt=receipts.find(r=>r.status==='observed'&&r.source.client_id===client.id);
    assert.equal(receipt.target.media_type,domain);
    // Both the client selector and the completed-download policy live under Providers.
    await navigate(page, 'Providers');
    await page.getByRole('combobox',{name:'Download client',exact:true}).selectOption(client.id);await page.getByLabel('Refresh media').selectOption(domain);
    const panel=page.getByRole('region',{name:'Completed downloads',exact:true});
    await panel.getByRole('button',{name:'Save import policy',exact:true}).waitFor();
    const policyUrl=`${origin}/api/v1/download-processing/policies/${client.id}/${domain}`;
    const inherited=await (await page.request.get(policyUrl)).json();assert.equal(inherited.enabled_override,null);assert.equal(inherited.enabled,true);assert.equal(inherited.mode,'copy');
    // A real inherited periodic observation admits the receipt; no manual refresh or policy save.
    const blocked=await poll(timeout=>processing(domain,timeout),rows=>rows.some(r=>r.status==='blocked'),'mapping conflict');
    assert.ok(blocked.some(r=>r.error_code==='path_mapping_missing'));assert.ok(blocked.every(r=>r.operation_id===null));
    // Saving the mapping retries the blocked import by itself, so manual retries are exercised before it.
    const saveMapping=()=>mapBesideRoots(domain,expectStatus);
    const blockedAgain=attempts=>poll(timeout=>processing(domain,timeout),rows=>rows.some(r=>r.receipt_id===receipt.id&&r.status==='blocked'&&r.total_preflight_attempts===attempts),`blocked after ${attempts} checks`);
    const checks=blocked.find(r=>r.receipt_id===receipt.id).total_preflight_attempts;
    await panel.getByRole('button',{name:'Check processing status',exact:true}).click();
    let retryAccepted=false,retryWrites=0;
    if(domain==='tv'){
      await page.route('**/api/v1/download-processing',async route=>{if(route.request().method()!=='POST')return route.continue();retryWrites++;const response=await route.fetch();assert.equal(response.status(),202);retryAccepted=true;await route.fulfill({response});});
      await page.route('**/api/v1/download-processing?*',route=>retryAccepted?route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:{code:'processing_storage_error',message:'Owned accepted retry readback failure'}})}):route.continue());
    }
    if(domain==='movies'){
      await page.goto(`${origin}/#/activity/queue/receipts/${receipt.id}`);
      const detail=page.getByRole('region',{name:'Download receipt',exact:true});
      await detail.getByText(/Saving the mapping retries this import/).last().waitFor();
      await detail.getByRole('button',{name:'Retry import',exact:true}).click();
      await blockedAgain(checks+1);
      await detail.getByRole('link',{name:'Back to Queue',exact:true}).click();
      const row=page.getByRole('row').filter({has:page.locator(`a[href="#/activity/queue/receipts/${receipt.id}"]`)});
      await row.getByRole('button',{name:/^Retry import of /}).click();
      await blockedAgain(checks+2);
      // Reasoning: #907 moved Download refresh & Completed-download handling to Settings -> Providers (#908).
      await navigate(page, 'Providers');
      await page.getByRole('combobox',{name:'Download client',exact:true}).selectOption(client.id);await page.getByLabel('Refresh media').selectOption(domain);
      await expectStatus(await page.request.post(`${origin}/api/fixture/fail-import-history?enabled=1`),204);
      await saveMapping();
    } else {
      // Import buttons name the title instead of a receipt or operation ID (#326).
      const retryImport=panel.getByRole('listitem').filter({hasText:`Receipt ${receipt.id}`}).getByRole('button',{name:/^Retry import of /});
      await retryImport.click();
      await panel.getByText('Write accepted; related settings or processing status readback incomplete. Check processing status.',{exact:true}).waitFor();assert.equal(await retryImport.isDisabled(),true,'An old blocked row cannot retry after accepted write with failed status readback');
      assert.equal(await page.getByRole('button',{name:'New provider',exact:true}).isDisabled(),true);
      await page.unroute('**/api/v1/download-processing?*');await page.unroute('**/api/v1/download-processing');await panel.getByRole('button',{name:'Check processing status',exact:true}).click();await panel.getByText('Saved policy and related settings checked. Review before another action.',{exact:true}).waitFor();assert.equal(retryWrites,1);
      await blockedAgain(checks+1);await saveMapping();
    }
    if(domain==='movies'){
      const failed=(await poll(timeout=>processing(domain,timeout),rows=>rows.some(r=>r.status==='importing'&&r.error_code==='import_failed'),'failed replacement'))[0];
      assert.ok(failed.operation_id);assert.equal(failed.import_phase,'published');
      assert.equal(await readFile(`${scratch}/movies/movie.mkv`,'utf8'),'scratch movie media','Failed replacement commit preserves original bytes');
      // Master-off denies new admission but cannot revoke recovery of this linked operation.
      await page.getByLabel('Enable completed-download handling',{exact:true}).uncheck();await page.getByRole('button',{name:'Save completed-download handling',exact:true}).click();
      await page.getByText('Completed-download domain setting saved.',{exact:true}).waitFor();
      assert.equal((await (await page.request.get(policyUrl)).json()).enabled,false);
      await expectStatus(await page.request.post(`${origin}/api/fixture/fail-import-history?enabled=0`),204);
      await panel.getByRole('button',{name:'Check processing status',exact:true}).click();
      let retries=0;
      await page.route('**/api/v1/download-processing',async route=>{if(route.request().method()!=='POST')return route.continue();retries++;const result=await route.fetch();assert.equal(result.status(),202);await route.abort('failed');});
      await panel.getByRole('listitem').filter({hasText:`Import ${failed.operation_id}`}).getByRole('button',{name:/^Resume import of /}).click();
      await panel.getByText('The request may have committed. Check processing status before another action.',{exact:true}).waitFor();assert.equal(retries,1);
      await page.unroute('**/api/v1/download-processing');
      await panel.getByRole('button',{name:'Check processing status',exact:true}).click();
      const done=(await poll(timeout=>processing(domain,timeout),rows=>rows.some(r=>r.status==='imported'),'resumed movie import'))[0];assert.equal(done.operation_id,failed.operation_id);assert.equal(done.retirement_state,'quarantined');assert.equal(done.recovery_bytes_retained,true);
      assert.equal(await readFile(`${scratch}/movies/.hrrdarr-replaced-${done.operation_id}/original`,'utf8'),'scratch movie media');
      await page.getByLabel('Enable completed-download handling',{exact:true}).check();await page.getByRole('button',{name:'Save completed-download handling',exact:true}).click();await page.getByText('Completed-download domain setting saved.',{exact:true}).waitFor();
    } else await poll(timeout=>processing(domain,timeout),rows=>rows.some(r=>r.status==='imported'),'TV import');
    await panel.getByRole('button',{name:'Check processing status',exact:true}).click();
    // Match the imported receipt because the UI now uses the library title (#326).
    await panel.getByRole('listitem').filter({hasText:`Receipt ${receipt.id}`}).locator('strong').filter({hasText:/: imported$/}).waitFor();
    if(domain==='movies')await panel.getByText('Previous file retained in a private recovery location. Recovery bytes are not automatically deleted.',{exact:true}).waitFor();
    await page.setViewportSize({width:390,height:844});assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'Completed import feedback must fit mobile');await page.setViewportSize({width:1280,height:720});
    const filename=domain==='tv'?'Refreshed.series.S01E02.1080p.WEB-DL.mkv':'Refreshed.movie.2021.1080p.WEB-DL.mkv';
    assert.equal((await readFile(`${scratch}/${domain}/${filename}`)).length,1048576);assert.equal((await readFile(`${scratch}/incoming/${filename}`)).length,1048576);
    assert.notEqual((await stat(`${scratch}/${domain}/${filename}`)).ino,(await stat(`${scratch}/incoming/${filename}`)).ino,'Inherited default copy retains independent source inode');
  }
  const added=await (await page.request.get(`${providerOrigin}/fixture-completed`)).json();assert.equal(added.length,2,'Retry/recovery must not add torrents again');assert.deepEqual(added.map(r=>r.category).sort(),['movies','tv']);
}

async function verifySearchGrab(setup) {
  const providerOrigin=process.env.UI_PROVIDER_ORIGIN;
  // Keep the earlier client's explicit schedule suppression and the RSS upgrade fixture independent.
  await navigate(page,'Providers');
  const name='Browser search qbittorrent';
  const editor=await fillProvider('qbittorrent',name,providerOrigin);
  await editor.getByLabel('Priority',{exact:true}).fill('3');
  await credentials('qbittorrent','fixture-good');
  const disabled=await submit(editor.getByRole('button',{name:'Save disabled',exact:true}),'/api/v1/providers');
  assert.equal(disabled.enabled,false);
  await editor.getByRole('button',{name:'Test saved provider',exact:true}).click();
  await editor.getByText(/Saved test: success/).waitFor();
  const client=await activateProvider(name);
  assert.equal(client.id,disabled.id);
  assert.equal((await page.request.post(`${providerOrigin}/fixture-search`)).status(),204);
  const providers=(await (await page.request.get(`${origin}/api/v1/providers`)).json()).items;
  const indexer=providers.find(p=>p.name==='Browser torznab');
  // Disabled peers sort before Torznab but after the client. A first-page-only picker cannot dispatch.
  for (let i = providers.length; i <= 25; i++) {
    const padding = await page.request.post(`${origin}/api/v1/providers`,{data:{
      name:`Browser staged indexer ${i}`, enabled:false, priority:indexer.priority, settings:indexer.settings,
    }});
    assert.equal(padding.status(),201,await padding.text());
  }
  const saved=page.getByRole('complementary',{name:'Saved providers'});
  await saved.getByRole('button',{name:'Refresh providers',exact:true}).click();
  await saved.getByRole('button',{name:'Next providers',exact:true}).click();
  await saved.getByRole('button',{name:/^Browser torznab /}).click();
  await page.getByRole('article',{name:'Provider editor'}).getByText('Saved status: Enabled.',{exact:true}).waitFor();
  let expectedAdds=2;
  for(const domain of ['tv','movies']) {
    for(const [external,mode] of [[202,'interactive'],[203,'automatic']]) {
      const title=`Search ${domain==='tv'?'series':'movie'} ${external}`;
      const create = mode === 'automatic';
      const path = `${scratch}/${create ? 'new' : 'search'}-${domain}-${external}`;
      const {item} = await add(domain,title,path,setup[domain],`Search ${external}`,create);
      const autoInit=page.waitForResponse(r=>r.url().endsWith('/api/v1/search/commands')&&r.request().method()==='POST');
      await page.getByRole('button',{name:domain==='tv'?'Search releases for Search pilot':'Search movie releases',exact:true}).click();
      let panel=page.getByRole('region',{name:'Release search',exact:true});
      assert.equal((await autoInit).status(),202);
      await panel.getByRole('button',{name:'Next search providers',exact:true}).click();
      await panel.getByLabel('Search indexer').selectOption(indexer.id);
      await panel.getByRole('button',{name:'Previous search providers',exact:true}).click();
      await panel.getByLabel('Search download client').selectOption(client.id);
      assert.equal(await panel.getByLabel('Search indexer').inputValue(),indexer.id);
      let creates=0,command;
      if(mode==='interactive') await page.route('**/api/v1/search/commands',async route=>{if(route.request().method()!=='POST')return route.continue();creates++;const response=await route.fetch();assert.equal(response.status(),202);command=await response.json();await route.abort('failed');});
      const accepted=mode==='automatic'?page.waitForResponse(r=>r.url().endsWith('/api/v1/search/commands')&&r.request().method()==='POST'):null;
      await panel.getByRole('button',{name:mode==='interactive'?'Interactive search':'Search and download best match',exact:true}).click();
      if(mode==='interactive') {
        await panel.getByText('The request may have committed. Check search status before another action.',{exact:true}).waitFor();assert.equal(creates,1);assert.equal(await panel.getByRole('button',{name:'Interactive search',exact:true}).isDisabled(),true);
        await page.unroute('**/api/v1/search/commands');await panel.getByRole('button',{name:'Check search status',exact:true}).click();
      } else {const response=await accepted;assert.equal(response.status(),202);command=await response.json();}
      await waitForCommand('/api/v1/search/commands',command.id,'succeeded');
      await panel.getByRole('button',{name:'Check search status',exact:true}).click();
      await panel.getByRole('button',{name:/^Rejection details for /}).first().click();
      await panel.getByText(/wrong_media_category/).waitFor();
      await panel.getByText(/The indexer category does not match this target/).waitFor();
      if(mode==='interactive') {
        assert.equal((await (await page.request.get(`${providerOrigin}/fixture-completed`)).json()).length,expectedAdds,'Listing retained offers must not submit');
        let grabs=0;
        await page.route('**/api/v1/search/results/*/grab',async route=>{grabs++;const response=await route.fetch();assert.ok(response.status()>=200&&response.status()<300);await route.abort('failed');});
        await panel.getByRole('button',{name:new RegExp('^Download .*720p')}).click();
        await panel.getByText('The request may have committed. Check search status before another action.',{exact:true}).waitFor();assert.equal(grabs,1);
        await page.unroute('**/api/v1/search/results/*/grab');await panel.getByRole('button',{name:'Check search status',exact:true}).click();
      }
      const deadline=Date.now()+15000;let last;
      while(Date.now()<deadline){const response=await page.request.get(`${origin}/api/v1/search/commands/${command.id}`,{timeout:Math.max(1,deadline-Date.now())});assert.equal(response.status(),200);last=await response.json();if(last.selected_candidate_status==='observed')break;await new Promise(r=>setTimeout(r,100));}
      assert.equal(last.selected_candidate_status,'observed',JSON.stringify(last));
      assert.equal(last.source.indexer_id,indexer.id);
      assert.equal(last.selected_client_id,client.id);
      const digit=domain==='tv'?(mode==='interactive'?'1':'6'):(mode==='interactive'?'3':'8');
      const added=await (await page.request.get(`${providerOrigin}/fixture-completed`)).json();expectedAdds++;assert.equal(added.length,expectedAdds);assert.equal(added.at(-1).hash,digit.repeat(40));assert.equal(added.at(-1).category,domain);
      await page.reload();await libraryType.getByRole('button',{name:domain==='tv'?'TV':'Movies',exact:true}).click();await page.getByRole('link',{name:new RegExp(`${title}.*0 files`)}).click();await page.getByRole('button',{name:domain==='tv'?'Search releases for Search pilot':'Search movie releases',exact:true}).click();
      panel=page.getByRole('region',{name:'Release search',exact:true});await panel.getByText(/^Download: observed/).waitFor();
      await page.setViewportSize({width:390,height:844});assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'Search receipt and rejected offers must fit mobile');await page.setViewportSize({width:1280,height:720});
      await panel.getByRole('link',{name:'View receipt',exact:true}).click();
      const download=page.getByRole('region',{name:'Download receipt',exact:true});
      const receiptHash=`#/activity/queue/receipts/${last.selected_candidate_id}`;
      await download.getByText(last.selected_candidate_id,{exact:true}).waitFor();
      assert.equal(new URL(page.url()).hash,receiptHash);
      await page.reload();
      await page.getByRole('heading',{level:1,name:'Download receipt',exact:true}).waitFor();
      await download.getByText(last.selected_candidate_id,{exact:true}).waitFor();
      await download.getByText(`${mode} · ${command.id}`,{exact:true}).waitFor();
      await download.getByRole('status').filter({hasText:'Observed in the download client. No import confirmed.'}).waitFor();
      assert.equal(new URL(page.url()).hash,receiptHash);
      assert.equal((await (await page.request.get(`${providerOrigin}/fixture-completed`)).json()).length,expectedAdds,'Receipt reload must never replay a grab');
      // Complete only this mock's actual submitted torrent, then let the inherited worker observe it.
      assert.equal((await page.request.post(`${providerOrigin}/fixture-complete-search?hash=malformed`)).status(),400);
      assert.equal((await page.request.post(`${providerOrigin}/fixture-complete-search?hash=${'f'.repeat(40)}`)).status(),404);
      assert.equal((await page.request.post(`${providerOrigin}/fixture-complete-search?hash=${digit.repeat(40)}`)).status(),204);
      const finish=Date.now()+90000;let imported;
      while(Date.now()<finish){const response=await page.request.get(`${origin}/api/v1/download-processing?receipt_id=${last.selected_candidate_id}`);assert.equal(response.status(),200);imported=(await response.json()).items.find(row=>row.status==='imported');if(imported)break;await page.waitForTimeout(250);}
      assert.ok(imported,`Default ${domain} ${mode} completion did not import`);
      const file=domain==='tv'?`Search.series.${external}.S01E01.${mode==='interactive'?'720p':'1080p'}.WEB-DL.mkv`:`Search.movie.${external}.2030.${mode==='interactive'?'720p':'1080p'}.WEB-DL.English.mkv`;
      await download.getByRole('status').filter({hasText:'Imported.'}).waitFor();
      await download.getByText(`${imported.operation_id}: ${imported.import_phase}`,{exact:true}).waitFor();
      await download.getByText(domain==='tv'?/^Import history: Episode file /:/^Import history: Movie file /).filter({hasText:file}).waitFor();
      await download.getByRole('link',{name:domain==='tv'?'View series files':'View movie files',exact:true}).click();
      const files=page.getByRole('region',{name:'File metadata',exact:true});
      await files.getByRole('row').filter({hasText:file}).filter({hasText:'1048576 stored bytes'}).waitFor();
      assert.equal(new URL(page.url()).hash,`#/${domain==='tv'?'tv/series':'movies'}/${item.id}`);
      await navigate(page, 'Queue');
      const overview=page.getByRole('region',{name:'Client downloads',exact:true});
      const owned=overview.locator(`a[href="${receiptHash}"]`);
      await owned.waitFor();
      assert.match(await owned.innerText(),/imported/i);
      await navigate(page, 'Providers');
      await page.getByRole('combobox',{name:'Download client',exact:true}).selectOption(client.id);await page.getByLabel('Refresh media').selectOption(domain);
      await page.getByRole('region',{name:'Completed downloads',exact:true}).getByText(`Import ${imported.operation_id}: ${imported.import_phase}`,{exact:true}).waitFor();
      await navigate(page, 'Library');await libraryType.getByRole('button',{name:domain==='tv'?'TV':'Movies',exact:true}).click();
      // Reload library through navigation/API, then inspect the real file association in the UI.
      await page.reload();await libraryType.getByRole('button',{name:domain==='tv'?'TV':'Movies',exact:true}).click();await page.getByRole('link',{name:new RegExp(`${title}.*\\b1 file\\b`)}).click();
      assert.equal((await readFile(`${path}/${file}`)).length,1048576);assert.equal((await readFile(`${scratch}/incoming/${file}`)).length,1048576);
      assert.equal((await (await page.request.get(`${origin}/api/v1/download-processing/policies/${client.id}/${domain}`)).json()).enabled_override,null);

    }
  }
}

async function verifyActivity() {
  const providerOrigin=process.env.UI_PROVIDER_ORIGIN;
  // Reuse the provider created through this browser, enabling its durable read worker.
  const provider=await activateProvider('Browser qbittorrent');
  const mode=async(value)=>assert.equal((await page.request.post(`${providerOrigin}/fixture-mode?mode=${value}`)).status(),204);
  const commands=async()=> (await (await page.request.get(`${origin}/api/v1/commands`)).json()).items;
  const waitCommand=async(id,status)=>{
    for(let i=0;i<120;i++) {
      const result=await (await page.request.get(`${origin}/api/v1/commands/${id}`)).json();
      if(result.status===status)return result;
      await page.waitForTimeout(250);
    }
    assert.fail(`Command ${id} did not reach ${status}`);
  };
  const trigger=async()=>{
    const response=page.waitForResponse(r=>r.url().endsWith('/api/v1/commands')&&r.request().method()==='POST');
    await page.getByRole('button',{name:'Refresh downloads',exact:true}).click();
    const result=await response;assert.equal(result.status(),202);
    return result.json();
  };
  // Enabled scopes now inherit observation immediately. Use a separate disabled client
  // for the deterministic never-observed contract; the default import clients stay untouched.
  const unobservedResponse=await page.request.post(`${origin}/api/v1/providers`,{data:{name:'Browser never-observed qbittorrent',enabled:false,priority:provider.priority,settings:provider.settings}});
  assert.equal(unobservedResponse.status(),201,await unobservedResponse.text());const unobserved=await unobservedResponse.json();assert.equal(unobserved.enabled,false);
  // Reasoning: #907 moved Download refresh, Refresh schedules, and Command history to Settings -> Providers (#908).
  const handling=page.getByRole('region',{name:'Download client handling and refresh settings',exact:true});
  await navigate(page, 'Providers');
  await handling.getByRole('combobox',{name:'Download client',exact:true}).selectOption(unobserved.id);
  for(const media of ['tv','movies']){
    await handling.getByLabel('Refresh media').selectOption(media);
    assert.equal((await page.request.get(`${origin}/api/v1/queue?provider_id=${unobserved.id}&media_type=${media}`)).status(),404);
    assert.equal(await handling.getByRole('button',{name:'Refresh downloads',exact:true}).isDisabled(),true);
  }
  await handling.getByRole('combobox',{name:'Download client',exact:true}).selectOption(provider.id);
  for(const media of ['tv','movies']) {
    await handling.getByLabel('Refresh media').selectOption(media);
    const command=await trigger();
    assert.equal(command.target.media_type,media);
    const completed=await waitCommand(command.id,'succeeded');assert.equal(completed.attempts,1);
    const queue=await (await page.request.get(`${origin}/api/v1/queue?provider_id=${provider.id}&media_type=${media}`)).json();
    assert.equal(queue.items.length,1);assert.equal(queue.items[0].association,null);
    assert.equal(queue.items[0].download.category,media);
  }
  await navigate(page, 'Queue');
  const overview = page.getByRole('region',{name:'Client downloads',exact:true});
  await overview.getByRole('row').filter({hasText:'Fixture download'}).first().waitFor();
  // One failed read must not discard an independent observation or invent ownership.
  const failTv=`**/api/v1/queue?provider_id=${provider.id}&media_type=tv&*`;
  await page.route(failTv,route=>route.fulfill({status:503,json:{error:{code:'unavailable',message:'Client offline'}}}));
  await overview.getByRole('button',{name:'Reload client downloads'}).click();
  await overview.getByRole('alert').filter({hasText:/TV.*unavailable/i}).waitFor();
  const unknown=overview.getByRole('row').filter({hasText:'Fixture download'}).filter({hasText:'Movies'});
  await unknown.getByText('Unassociated',{exact:true}).waitFor();
  assert.equal(await unknown.getByRole('link').count(),0);
  await page.unroute(failTv);
  await overview.getByRole('button',{name:'Reload client downloads'}).click();
  await overview.getByRole('row').filter({hasText:'Fixture download'}).filter({hasText:'TV'}).waitFor();
  await navigate(page, 'Providers');
  await mode(1);
  const failing=await trigger();
  await waitCommand(failing.id,'retry_wait');
  await handling.getByRole('button',{name:'Reload download handling',exact:true}).click();
  await handling.getByRole('heading',{name:'refresh_downloads: retry_wait',exact:true}).waitFor();
  const failed=await waitCommand(failing.id,'failed');assert.equal(failed.attempts,3);
  await handling.getByRole('button',{name:'Reload download handling',exact:true}).click();
  await handling.getByText(failed.error_code,{exact:false}).first().waitFor();
  assert.doesNotMatch(await page.locator('body').innerText(),/PRIVATE_FIXTURE/);
  await mode(2);
  const cancelling=await trigger();await waitCommand(cancelling.id,'running');
  await handling.getByRole('button',{name:'Cancel command',exact:true}).click();
  await waitCommand(cancelling.id,'cancelled');
  await mode(0);
  await handling.getByRole('button',{name:'Delete command history',exact:true}).click();
  await handling.getByRole('button',{name:'Confirm delete history',exact:true}).click();
  await handling.getByText('Terminal command history deleted. Downloads and media were not deleted.',{exact:true}).waitFor();
  assert.equal((await page.request.get(`${origin}/api/v1/commands/${cancelling.id}`)).status(),404);
  let posted=0, lostId;
  await page.route('**/api/v1/commands',async route=>{
    if(route.request().method()!=='POST')return route.continue();
    posted++;
    const response=await route.fetch();lostId=(await response.json()).id;
    await route.abort('failed');
  });
  await handling.getByRole('button',{name:'Refresh downloads',exact:true}).click();
  await handling.getByText('The request may have committed. Related writes remain blocked until a complete readback. Reload download handling to inspect saved settings.',{exact:true}).waitFor();
  assert.equal(await handling.getByRole('button',{name:'Refresh downloads',exact:true}).isDisabled(),true);
  await page.unroute('**/api/v1/commands');
  await waitCommand(lostId,'succeeded');
  await handling.getByRole('button',{name:'Reload download handling',exact:true}).click();
  // The button names the client (#326); the command ID stays beside it.
  await handling.getByRole('row').filter({hasText:lostId}).getByRole('button',{name:/^Inspect refresh of /}).waitFor();
  assert.equal(posted,1,'Unknown request outcome must not automatically replay');
  // Fresh provider scopes already inherit automatic observation. This explicit save changes only the selected movie schedule; the TV default remains independent.
  await handling.getByLabel('Interval seconds',{exact:true}).fill('86400');
  await handling.getByLabel('Request automatic observation',{exact:true}).check();
  await handling.getByRole('button',{name:'Save refresh schedule',exact:true}).click();
  await handling.getByText('Refresh schedule saved.',{exact:true}).waitFor();
  let schedules=await (await page.request.get(`${origin}/api/v1/download-refresh/schedules`)).json();
  let movieSchedule=schedules.find(s=>s.target.provider_id===provider.id&&s.target.media_type==='movies');
  assert.ok(movieSchedule);assert.equal(movieSchedule.intent,'explicit');assert.equal(movieSchedule.requested_enabled,true);
  assert.equal(movieSchedule.enabled,true);assert.equal(movieSchedule.interval_seconds,86400);
  const savedRevision=movieSchedule.revision;
  const before=await commands();
  await page.reload();await navigate(page, 'Providers');
  await handling.getByRole('combobox',{name:'Download client',exact:true}).selectOption(provider.id);
  await handling.getByLabel('Refresh media').selectOption('movies');
  await page.waitForFunction(()=>Array.from(document.querySelectorAll('input[type=number]')).some(input=>input.value==='86400'));
  assert.equal(await handling.getByLabel('Interval seconds',{exact:true}).inputValue(),'86400');
  assert.equal(await handling.getByLabel('Request automatic observation',{exact:true}).isChecked(),true);
  await handling.getByLabel('Request automatic observation',{exact:true}).uncheck();
  await handling.getByRole('button',{name:'Save refresh schedule',exact:true}).click();
  await handling.getByText('Refresh schedule saved.',{exact:true}).waitFor();
  schedules=await (await page.request.get(`${origin}/api/v1/download-refresh/schedules`)).json();
  movieSchedule=schedules.find(s=>s.target.provider_id===provider.id&&s.target.media_type==='movies');
  assert.equal(movieSchedule.enabled,false);assert.equal(movieSchedule.requested_enabled,false);assert.ok(movieSchedule.revision>savedRevision);
  await handling.getByRole('button',{name:'Delete schedule',exact:true}).click();
  await handling.getByRole('button',{name:'Confirm delete schedule',exact:true}).click();
  await handling.getByText('Automatic observation suppressed. Existing imports remain.',{exact:true}).waitFor();
  schedules=await (await page.request.get(`${origin}/api/v1/download-refresh/schedules`)).json();
  assert.ok(!schedules.some(s=>s.target.provider_id===provider.id&&s.target.media_type==='movies'));
  assert.equal((await (await page.request.get(`${origin}/api/v1/download-processing/policies/${provider.id}/movies`)).json()).observation_suppressed,true);
  // Ignore independent TV defaults: reads must not enqueue on the now-suppressed movie scope.
  const scoped=items=>items.filter(c=>c.target.provider_id===provider.id&&c.target.media_type==='movies');
  assert.ok(scoped(await commands()).length<=scoped(before).length+1);
  const filtered=page.waitForResponse(r=>r.url().includes('/api/v1/commands?')&&r.url().includes('media_type=tv'));
  await handling.getByLabel('Command media').selectOption('tv');
  assert.ok((await (await filtered).json()).items.every(command=>command.target.media_type==='tv'));
}

async function verifyMetadataRefresh() {
  const metadataOrigin=process.env.UI_METADATA_ORIGIN;
  assert.ok(metadataOrigin,'Set UI_METADATA_ORIGIN from the owned fixture');
  assert.equal(new URL(metadataOrigin).hostname,'127.0.0.1');
  const mode=async(value)=>assert.equal((await page.request.post(`${metadataOrigin}/fixture-metadata-mode?mode=${value}`)).status(),204);
  const history=async(domain)=>{const response=await page.request.get(`${origin}/api/v1/metadata-refresh/commands?media_type=${domain}&${domain==='tv'?'series_id':'movie_id'}=1`);assert.equal(response.status(),200);return (await response.json()).items;};
  const panel=page.getByRole('region',{name:'Metadata refresh',exact:true});
  await navigate(page, 'Library');
  await libraryType.getByRole('button',{name:'TV',exact:true}).click();
  await page.getByRole('link',{name:/Fixture series.*\b1 file\b/}).click();
  await panel.getByRole('button',{name:'Refresh metadata',exact:true}).waitFor();
  await panel.getByText('TV library refresh every 12 hours',{exact:true}).waitFor();
  await page.getByText('Library settings',{exact:true}).click();
  await page.getByLabel('Series type').selectOption('daily');
  await mode(1);
  // The server accepts a command but its response is lost. UI must not retry the POST.
  let postCount=0;
  await page.route('**/api/v1/metadata-refresh/commands',async route=>{
    if(route.request().method()!=='POST'){await route.continue();return;}
    postCount++;await route.fetch();await route.abort('failed');
  });
  await panel.getByRole('button',{name:'Refresh metadata',exact:true}).click();
  await panel.getByText(/request may have committed/).waitFor();
  assert.equal(await panel.getByRole('button',{name:'Refresh metadata',exact:true}).isDisabled(),true);
  await page.unroute('**/api/v1/metadata-refresh/commands');
  await panel.getByRole('button',{name:'Check metadata status',exact:true}).click();
  await panel.getByRole('heading',{name:'refresh_series: succeeded',exact:true}).waitFor();
  assert.equal(postCount,1);assert.equal((await history('tv')).length,1);
  assert.equal(await page.getByLabel('Series type').inputValue(),'daily','Completion must preserve unsaved form edits');
  await panel.getByRole('button',{name:'Reload library details',exact:true}).click();
  await page.getByRole('article').getByRole('heading',{name:'Refreshed series',exact:true}).waitFor();
  await page.getByRole('button',{name:'Unmonitor Refreshed pilot',exact:true}).waitFor();
  await page.getByRole('button',{name:'Monitor New episode',exact:true}).waitFor();
  assert.match(await page.getByRole('article').innerText(),/pilot.mkv/);
  await page.getByRole('button',{name:'Monitor series',exact:true}).waitFor();
  await libraryType.getByRole('button',{name:'Movies',exact:true}).click();
  await page.getByRole('link',{name:/Fixture movie.*\b1 file\b/}).click();
  await panel.getByText('0 metadata commands for this title.',{exact:true}).waitFor();
  await panel.getByRole('button',{name:'Refresh metadata',exact:true}).click();
  await panel.getByRole('heading',{name:'refresh_movie: succeeded',exact:true}).waitFor();
  const movieHistory=await history('movies');assert.equal(movieHistory.length,1);assert.deepEqual(movieHistory[0].target,{media_type:'movies',movie_id:1});
  await panel.getByRole('button',{name:'Reload library details',exact:true}).click();
  await page.getByRole('article').getByRole('heading',{name:'Refreshed movie',exact:true}).waitFor();
  await page.getByRole('button',{name:'Monitor movie',exact:true}).waitFor();
  await panel.getByText('Movie library refresh every 24 hours',{exact:true}).waitFor();
  assert.match(await page.getByRole('article').innerText(),/1 associated file /);
  await mode(3);
  await panel.getByRole('button',{name:'Refresh metadata',exact:true}).click();
  await panel.getByRole('button',{name:'Cancel metadata refresh',exact:true}).click();
  await panel.getByRole('heading',{name:'refresh_movie: cancelled',exact:true}).waitFor();
  await panel.getByRole('button',{name:'Delete metadata command history',exact:true}).click();
  await panel.getByRole('button',{name:'Confirm delete metadata history',exact:true}).click();
  assert.equal((await history('movies')).some(command=>command.status==='cancelled'),false);
  await mode(2);
  // A 5s UI poll can land during the next attempt and miss retry_wait entirely.
  // Check the accepted command and request a UI read while its retry is pending.
  const retryCommand=await submit(panel.getByRole('button',{name:'Refresh metadata',exact:true}),'/api/v1/metadata-refresh/commands',202);
  await waitForCommand('/api/v1/metadata-refresh/commands',retryCommand.id,'retry_wait');
  await panel.getByRole('button',{name:'Check metadata status',exact:true}).click();
  await panel.getByRole('heading',{name:'refresh_movie: retry_wait',exact:true}).waitFor();
  assert.match(await panel.innerText(),/metadata_unavailable/);
  await panel.getByRole('button',{name:'Cancel metadata refresh',exact:true}).click();
  await panel.getByRole('heading',{name:'refresh_movie: cancelled',exact:true}).waitFor();
  // Leave while TV refresh is running; late reads must never replace movie detail.
  await mode(3);
  await libraryType.getByRole('button',{name:'TV',exact:true}).click();
  await page.getByRole('link',{name:/Refreshed series.*\b1 file\b/}).click();
  // Bind this assertion to the newly accepted command, never an earlier success.
  const accepted=page.waitForResponse(response=>response.url().endsWith('/api/v1/metadata-refresh/commands')&&response.request().method()==='POST');
  await panel.getByRole('button',{name:'Refresh metadata',exact:true}).click();
  const acceptedResponse=await accepted;assert.equal(acceptedResponse.status(),202);
  const lateCommand=await acceptedResponse.json();
  assert.deepEqual(lateCommand.target,{media_type:'tv',series_id:1});
  await libraryType.getByRole('button',{name:'Movies',exact:true}).click();
  await page.getByRole('link',{name:/Refreshed movie.*\b1 file\b/}).click();
  await waitForCommand('/api/v1/metadata-refresh/commands',lateCommand.id,'succeeded');
  await page.getByRole('article').getByRole('heading',{name:'Refreshed movie',exact:true}).waitFor();
  assert.ok((await history('movies')).every(command=>command.target.media_type==='movies'));
  await mode(1);
  const before=(await history('movies')).length;
  await page.reload();await libraryType.getByRole('button',{name:'Movies',exact:true}).click();
  await page.getByRole('link',{name:/Refreshed movie.*\b1 file\b/}).click();
  await panel.getByRole('button',{name:'Check metadata status',exact:true}).click();
  assert.equal((await history('movies')).length,before,'Readback and reload do not enqueue metadata refresh');
  assert.equal(await readFile(`${scratch}/tv/pilot.mkv`,'utf8'),'scratch episode media');
  assert.equal(await readFile(`${scratch}/movies/movie.mkv`,'utf8'),'scratch movie media');
}

async function verifyBlocklist() {
  const imported=await page.request.post(`${origin}/api/fixture/import-blocklists`);
  assert.equal(imported.status(),200,await imported.text());
  const reports=await imported.json();assert.equal(reports.length,2);
  for(const report of reports){assert.equal(report.applied,true);assert.equal(report.conflicts,0);}
  const read=async(query='')=>{const response=await page.request.get(`${origin}/api/v1/blocklist?limit=100${query}`);assert.equal(response.status(),200);return response.json();};
  let records=await read();assert.equal(records.total,27);
  const tv=records.items.find(item=>item.source_title==='Blocked TV pack');
  const movie=records.items.find(item=>item.source_title==='Blocked movie');
  assert.equal(tv.id.source_id,movie.id.source_id);
  assert.equal(tv.target.series_id,movie.target.movie_id,'Equal numeric parent IDs must retain distinct domains');
  assert.equal(tv.target.episode_ids.length,2);assert.equal(new Set(tv.target.episode_ids).size,2);
  assert.notEqual(tv.id.fingerprint,movie.id.fingerprint);
  assert.ok(!JSON.stringify(records).includes('PRIVATE_BLOCKLIST_SENTINEL'));
  assert.ok(!JSON.stringify(records).includes('private-indexer'));
  await navigate(page, 'Blocklist');
  await page.getByText('27 matching entries. Selection applies only to the current page.',{exact:true}).waitFor();
  const next=page.waitForResponse(response=>response.url().includes('/api/v1/blocklist?')&&response.url().includes('offset=25'));
  await page.getByRole('button',{name:'Next blocklist page',exact:true}).click();
  assert.equal((await (await next).json()).items.length,2);
  await page.getByLabel('Blocklist media').selectOption('tv');
  await page.getByRole('listbox',{name:'Library titles',exact:true}).selectOption(String(tv.target.series_id));
  await page.getByLabel('Blocklist protocol').selectOption('torrent');
  const filtered=page.waitForResponse(response=>response.url().includes('/api/v1/blocklist?')&&response.url().includes('series_ids='));
  await page.getByRole('button',{name:'Apply blocklist filters',exact:true}).click();
  const filterResponse=await filtered;
  assert.equal(new URL(filterResponse.url()).searchParams.get('series_ids'),String(tv.target.series_id));
  assert.equal((await filterResponse.json()).total,1);
  await page.getByRole('button',{name:'Blocked TV pack',exact:true}).click();
  const detail=page.getByRole('region',{name:'Blocklist entry detail'});
  await detail.getByRole('link',{name:'Blocklist series'}).waitFor();
  for(const title of ['Blocked pilot','Blocked second','English']) await detail.getByText(title,{exact:true}).waitFor();
  assert.match(await detail.innerText(),/Imported/);
  assert.ok(!(await page.locator('body').innerText()).includes('PRIVATE_BLOCKLIST_SENTINEL'));
  // Single removal requires confirmation; abandoning it has no effect.
  await page.getByRole('button',{name:'Remove this entry',exact:true}).click();
  await page.getByRole('button',{name:'Keep blocklist entries',exact:true}).click();
  assert.equal((await read()).total,27);
  await page.getByRole('button',{name:'Remove this entry',exact:true}).click();
  await page.getByRole('button',{name:'Confirm blocklist removal',exact:true}).click();
  await page.getByText('Blocklist entries removed. Library records, files and client downloads remain intact.',{exact:true}).waitFor();
  assert.equal((await read()).total,26);
  await page.getByLabel('Blocklist media').selectOption('');
  await page.getByLabel('Blocklist protocol').selectOption('');
  await page.getByRole('button',{name:'Apply blocklist filters',exact:true}).click();
  await page.getByLabel('Select movies Blocked movie (1)',{exact:true}).check();
  await page.getByLabel('Select tv Blocked TV pilot (2)',{exact:true}).check();
  await page.getByRole('button',{name:'Remove selected entries (2)',exact:true}).click();
  let deletes=0;
  await page.route('**/api/v1/blocklist/bulk',async route=>{deletes++;await route.fetch();await route.abort('failed');});
  await page.getByRole('button',{name:'Confirm blocklist removal',exact:true}).click();
  await page.getByText(/removal may have completed/).waitFor();
  assert.equal(await page.getByRole('button',{name:'Remove selected entries (2)',exact:true}).isDisabled(),true);
  await page.unroute('**/api/v1/blocklist/bulk');
  await page.getByRole('button',{name:'Refresh blocklist',exact:true}).click();
  await page.getByText('24 matching entries. Selection applies only to the current page.',{exact:true}).waitFor();
  assert.equal(deletes,1,'Lost deletion response must never cause automatic replay');
  const replay=await page.request.post(`${origin}/api/fixture/import-blocklists`);assert.equal(replay.status(),200);
  const replayReports=await replay.json();assert.equal(replayReports.length,2);
  for(const report of replayReports){assert.equal(report.applied,true);assert.equal(report.conflicts,0);}
  records=await read();assert.equal(records.total,24,'Same-snapshot replay must retain removals');
  assert.ok(records.items.every(item=>item.target.media_type==='tv'));
  await page.reload();await navigate(page, 'Blocklist');
  await page.getByText('24 matching entries. Selection applies only to the current page.',{exact:true}).waitFor();
  assert.equal(await readFile(`${scratch}/tv/pilot.mkv`,'utf8'),'scratch episode media');
  assert.equal(await readFile(`${scratch}/movies/movie.mkv`,'utf8'),'scratch movie media');
}


async function verifyClearBlocklist() {
  const importPair=async(route)=>{const response=await page.request.post(`${origin}/api/fixture/${route}`);assert.equal(response.status(),200);const reports=await response.json();assert.equal(reports.length,2);for(const report of reports){assert.equal(report.applied,true);assert.equal(report.conflicts,0);}};
  const read=async()=> (await page.request.get(`${origin}/api/v1/blocklist?limit=100`)).json();
  await importPair('import-clear-blocklists');assert.equal((await read()).total,51);
  await page.getByLabel('Blocklist media').selectOption('movies');
  await page.getByRole('button',{name:'Apply blocklist filters',exact:true}).click();
  await page.getByText('1 matching entries. Selection applies only to the current page.',{exact:true}).waitFor();
  await page.getByLabel('Clear domain').selectOption('tv');
  await page.getByRole('button',{name:'Clear entire domain',exact:true}).click();
  assert.match(await page.getByRole('region',{name:'Confirm whole-domain clear'}).innerText(),/regardless of the current filters/);
  await page.getByRole('button',{name:'Keep domain blocklist',exact:true}).click();assert.equal((await read()).total,51);
  // Occupy the same worker with a bounded read so queued cancellation is observable.
  await page.request.post(`${process.env.UI_METADATA_ORIGIN}/fixture-metadata-mode?mode=3`);
  const hold=await (await page.request.post(`${origin}/api/v1/metadata-refresh/commands`,{data:{target:{media_type:'tv',series_id:1},priority:'normal'}})).json();
  await waitForCommand('/api/v1/metadata-refresh/commands',hold.id,'running');
  await page.getByLabel('Clear domain').selectOption('movies');
  await page.getByRole('button',{name:'Clear entire domain',exact:true}).click();
  const queuedResponse=page.waitForResponse(r=>r.url().endsWith('/api/v1/blocklist/clear-commands')&&r.request().method()==='POST');
  await page.getByRole('button',{name:'Confirm clear Movies blocklist',exact:true}).click();
  const queued=await (await queuedResponse).json();
  await page.getByRole('button',{name:'Cancel clear command',exact:true}).click();
  await waitForCommand('/api/v1/blocklist/clear-commands',queued.id,'cancelled');
  assert.equal((await read()).total,51);
  await page.getByLabel('Clear domain').selectOption('tv');
  await page.getByRole('button',{name:'Clear entire domain',exact:true}).click();
  let posts=0, accepted;
  await page.route('**/api/v1/blocklist/clear-commands',async route=>{if(route.request().method()!=='POST')return route.continue();posts++;const result=await route.fetch();accepted=await result.json();await route.abort();});
  await page.getByRole('button',{name:'Confirm clear TV blocklist',exact:true}).click();
  await page.getByText(/The request may have committed/).waitFor();
  assert.equal(await page.getByRole('button',{name:'Clear entire domain',exact:true}).isDisabled(),true);
  await page.unroute('**/api/v1/blocklist/clear-commands');
  await waitForCommand('/api/v1/blocklist/clear-commands',accepted.id,'succeeded');
  await page.getByRole('button',{name:'Check clear command status',exact:true}).click();
  await page.getByRole('heading',{name:'tv clear: succeeded',exact:true}).waitFor();
  assert.match(await page.getByRole('region',{name:'Clear command detail'}).innerText(),/Records removed\s+50/);assert.equal(posts,1);
  let records=await read();assert.equal(records.total,1);assert.equal(records.items[0].target.media_type,'movies');
  await importPair('import-blocklists');await importPair('import-clear-blocklists');assert.equal((await read()).total,1);
  await page.getByRole('button',{name:'Delete clear command history',exact:true}).click();
  await page.getByRole('button',{name:'Confirm delete clear history',exact:true}).click();
  await page.getByLabel('Clear domain').selectOption('movies');
  await page.getByRole('button',{name:'Clear entire domain',exact:true}).click();
  const movieResponse=page.waitForResponse(r=>r.url().endsWith('/api/v1/blocklist/clear-commands')&&r.request().method()==='POST');
  await page.getByRole('button',{name:'Confirm clear Movies blocklist',exact:true}).click();
  const movieClear=await (await movieResponse).json();
  await waitForCommand('/api/v1/blocklist/clear-commands',movieClear.id,'succeeded',1);
  await importPair('import-blocklists');await importPair('import-clear-blocklists');assert.equal((await read()).total,0);
  await page.reload();await navigate(page, 'Blocklist');
  await page.getByText('0 matching entries. Selection applies only to the current page.',{exact:true}).waitFor();
  assert.equal(await readFile(`${scratch}/tv/pilot.mkv`,'utf8'),'scratch episode media');
  assert.equal(await readFile(`${scratch}/movies/movie.mkv`,'utf8'),'scratch movie media');
}

async function verifyNaming() {
  await navigate(page, 'Naming');
  const panel=page.getByRole('region',{name:'Naming'});
  await panel.getByLabel('Standard episode format').waitFor();
  assert.equal(await panel.getByLabel('Rename on automated import').isChecked(),false);
  assert.equal(await panel.getByLabel('Colon replacement').inputValue(),'smart');
  await panel.getByText('Not configured.',{exact:true}).first().waitFor();
  assert.equal(await panel.getByText('Not configured.',{exact:true}).count(),6,'Fresh install must show every TV format field unconfigured');

  const tvTemplate='{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]';
  await panel.getByLabel('Standard episode format').fill(tvTemplate);
  await panel.getByText('Example: Halcyon Vale - S03E07 - The Long Dark [WEBDL-1080p]',{exact:true}).waitFor();
  const tvSaved=page.waitForResponse(r=>r.url().endsWith('/api/v1/tv/config/naming')&&r.request().method()==='PUT');
  await panel.getByRole('button',{name:'Save naming settings',exact:true}).click();
  assert.equal((await tvSaved).status(),200);
  await panel.getByText('Naming settings saved.',{exact:true}).waitFor();
  let stored=await (await page.request.get(`${origin}/api/v1/tv/config/naming`)).json();
  assert.equal(stored.standard_episode_format,tvTemplate);assert.equal(stored.rename_enabled,false);

  await panel.getByRole('button',{name:'Movies',exact:true}).click();
  await panel.getByLabel('Standard movie format').waitFor();
  assert.equal(await panel.getByLabel('Standard episode format').count(),0,'Switching domain must remove TV-only fields');
  const movieTemplate='{Movie Title} ({Release Year}) {Edition Tags} [{Quality Title}]';
  await panel.getByLabel('Standard movie format').fill(movieTemplate);
  await panel.getByText("Example: The Wandering Harbor (2023) Director's Cut [Bluray-1080p]",{exact:true}).waitFor();
  const movieSaved=page.waitForResponse(r=>r.url().endsWith('/api/v1/movies/config/naming')&&r.request().method()==='PUT');
  await panel.getByRole('button',{name:'Save naming settings',exact:true}).click();
  assert.equal((await movieSaved).status(),200);
  await panel.getByText('Naming settings saved.',{exact:true}).waitFor();
  stored=await (await page.request.get(`${origin}/api/v1/movies/config/naming`)).json();
  assert.equal(stored.standard_movie_format,movieTemplate);
  const movieRevision=stored.revision;

  // A real unknown-token rejection must reach both the debounced preview and the save path unmodified.
  const preview=page.waitForResponse(r=>r.url().includes('/api/v1/movies/config/naming/examples'));
  await panel.getByLabel('Standard movie format').fill('{Not A Token}');
  const previewResponse=await preview;assert.equal(previewResponse.status(),400);
  const previewMessage=(await previewResponse.json()).error.message;
  assert.match(previewMessage,/Not A Token/);
  await panel.getByText(`Preview error: ${previewMessage}`,{exact:true}).waitFor();
  const rejected=page.waitForResponse(r=>r.url().endsWith('/api/v1/movies/config/naming')&&r.request().method()==='PUT');
  await panel.getByRole('button',{name:'Save naming settings',exact:true}).click();
  const rejectedResponse=await rejected;assert.equal(rejectedResponse.status(),400);
  const rejectedBody=await rejectedResponse.json();
  assert.equal(rejectedBody.error.code,'unknown_naming_token');
  await panel.getByRole('alert').filter({hasText:rejectedBody.error.message}).waitFor();
  const afterReject=await (await page.request.get(`${origin}/api/v1/movies/config/naming`)).json();
  assert.equal(afterReject.revision,movieRevision,'A rejected save must never bump the stored revision');
  assert.equal(afterReject.standard_movie_format,movieTemplate,'A rejected save must never overwrite the last valid stored template');
}

try {
  await page.goto(origin);
  const browse = await page.request.get(`${origin}/api/v1/filesystem`, {params:{path:`${scratch}/`}});
  assert.equal(browse.status(),200);
  assert.ok((await browse.json()).directories.some(entry=>entry.path===`${scratch}/tv/`));
  for (const endpoint of ['filesystem','filesystem/type','filesystem/media-files']) {
    const denied = await page.request.get(`${origin}/api/v1/${endpoint}`, {params:{path:`${scratch}/tv/../movies`}});
    assert.equal(denied.status(),403,'Reject traversal before filesystem lookup or classification');
  }
  const escapedRoot = await page.request.post(`${origin}/api/v1/tv/root-folders`,{data:{path:`${scratch}/tv/../movies`}});
  assert.equal(escapedRoot.status(),403,'Reject traversal before a root write probe');
  const tv = await add('tv', 'Fixture series', `${scratch}/tv`);
  const collection=page.getByRole('complementary',{name:'Library collection'});
  for(const preset of ['pilot','all']){
    await collection.getByLabel('Select Fixture series',{exact:true}).check();
    await collection.getByLabel('Episode monitoring').selectOption(preset);
    await collection.getByRole('button',{name:'Apply episode monitoring'}).click();
    // Pilot must remain a per-episode choice when metadata adds new siblings.
    await page.getByRole('button',{name:preset==='pilot'?'Season 1: unmonitored':'Season 1: monitored',exact:true}).waitFor();
    await page.getByRole('button',{name:'Unmonitor Pilot',exact:true}).waitFor();
    await page.getByRole('button',{name:preset==='pilot'?'Monitor Second episode':'Unmonitor Second episode',exact:true}).waitFor();
  }
  await page.getByRole('button', {name:'Unmonitor series', exact:true}).click();
  await page.getByRole('button', {name:'Monitor series', exact:true}).waitFor();
  await page.getByRole('button', {name:'Season 1: monitored', exact:true}).click();
  await page.getByRole('button', {name:'Season 1: unmonitored', exact:true}).waitFor();
  await page.getByRole('button', {name:'Monitor Pilot', exact:true}).click();
  await page.getByRole('button', {name:'Unmonitor Pilot', exact:true}).waitFor();
  await page.getByRole('button', {name:'Import Pilot', exact:true}).click();
  const unexecuted=await prepare(`${scratch}/incoming/episode.mkv`, `${scratch}/tv/pilot.mkv`);
  await manualRow(unexecuted.operationId).getByRole('button', {name:'Edit unexecuted preview', exact:true}).click();
  await manual.getByRole('button', {name:'Preview import', exact:true}).click();
  const confirmed = await receipt();
  await manualRow(confirmed.operationId).getByRole('button', {name:'Execute import', exact:true}).waitFor();
  assert.notEqual(confirmed.operationId,unexecuted.operationId,'Editing captures a new immutable preview identity');
  assert.equal(confirmed.request.target.media_type, 'episode');
  await page.reload();
  await openManualImport();
  await manualRow(confirmed.operationId).getByRole('button', {name:'Execute import', exact:true}).waitFor();
  assert.equal((await receipt()).operationId, confirmed.operationId);
  let executions = 0;
  await page.route('**/api/v1/imports/*/execute', async route => {
    executions++;
    const response = await route.fetch(); // Real handler completes; only the browser response is lost.
    assert.equal(response.status(), 200);
    await route.abort('failed');
  });
  await manualRow(confirmed.operationId).getByRole('button', {name:'Execute import', exact:true}).click();
  await manualRow(confirmed.operationId).getByRole('button', {name:'Dismiss receipt', exact:true}).waitFor();
  assert.equal(executions, 1, 'Lost response must reconcile, never submit another execution automatically');
  assert.equal((await receipt()).operationId, confirmed.operationId);
  assert.equal((await actualOperation(confirmed)).status, 'complete');
  await page.unroute('**/api/v1/imports/*/execute');
  assert.equal(await readFile(`${scratch}/tv/pilot.mkv`, 'utf8'), 'scratch episode media');
  assert.equal(await readFile(`${scratch}/incoming/episode.mkv`, 'utf8'), 'scratch episode media');
  // Completed identities are explicitly forgotten before unrelated library/settings flows.
  await manualRow(confirmed.operationId).getByRole('button', {name:'Dismiss receipt', exact:true}).click();
  assert.equal(await manualRow(confirmed.operationId).count(),0);
  // A late TV lookup must not render in the movie scope.
  await page.getByRole('button', {name:'Add series', exact:true}).click();
  await page.getByLabel('Search catalogue').fill('slow');
  await page.getByRole('button', {name:'Search', exact:true}).click();
  await libraryType.getByRole('button',{name:'Movies',exact:true}).click();
  await page.waitForTimeout(2200); // Owned fixture deliberately delays this request by two seconds.
  assert.equal(await page.locator('.lookup-results button').count(), 0);
  const movies = await add('movies', 'Fixture movie', `${scratch}/movies`);
  assert.equal(tv.item.id,movies.item.id,'Reloaded details must distinguish series and movies with the same ID');
  await page.getByRole('button', {name:'Unmonitor movie', exact:true}).click();
  await page.getByRole('button', {name:'Monitor movie', exact:true}).waitFor();
  await prepare(`${scratch}/incoming/movie.mkv`, `${scratch}/movies/movie.mkv`);
  const movieReceipt = await receipt();
  assert.equal(movieReceipt.request.target.media_type, 'movie');
  assert.equal(movieReceipt.request.target.id, confirmed.request.target.id);
  // Simulate a request lost before delivery: retain the same preview for explicit resume.
  await page.route('**/api/v1/imports/*/execute', route => route.abort('failed'));
  await manualRow(movieReceipt.operationId).getByRole('button', {name:'Execute import', exact:true}).click();
  await manualRow(movieReceipt.operationId).getByRole('button', {name:'Resume import', exact:true}).waitFor();
  // The row-scoped click below waits for fresh reconciliation and enabled recovery.
  assert.equal((await receipt()).operationId, movieReceipt.operationId);
  await page.unroute('**/api/v1/imports/*/execute');
  await page.reload();
  await openManualImport();
  await manualRow(movieReceipt.operationId).getByRole('button', {name:'Resume import', exact:true}).click();
  await manualRow(movieReceipt.operationId).getByRole('button', {name:'Dismiss receipt', exact:true}).waitFor();
  assert.equal((await receipt()).operationId, movieReceipt.operationId);
  assert.equal((await actualOperation(movieReceipt)).status,'complete');
  assert.equal(await readFile(`${scratch}/movies/movie.mkv`, 'utf8'), 'scratch movie media');
  await manualRow(movieReceipt.operationId).getByRole('button',{name:'Dismiss receipt',exact:true}).click();
  assert.equal(await manualRow(movieReceipt.operationId).count(),0);
  await page.reload();
  await libraryType.getByRole('button',{name:'Movies',exact:true}).click();
  await page.getByRole('link',{name:/Fixture movie.*\b1 file\b/}).click();
  await page.getByRole('button', {name:'Monitor movie', exact:true}).waitFor();
  assert.match(await page.getByRole('article').innerText(), /1 associated file /);
  await libraryType.getByRole('button',{name:'TV',exact:true}).click();
  await page.getByRole('link',{name:/Fixture series.*\b1 file\b/}).click();
  await page.getByRole('button', {name:'Monitor series', exact:true}).waitFor();
  await page.getByRole('button', {name:'Unmonitor Pilot', exact:true}).waitFor();
  await page.getByRole('button', {name:'Monitor Second episode', exact:true}).waitFor();
  assert.match(await page.getByRole('article').innerText(), /pilot.mkv/);
  await verifyProviders();
  await verifyActivity();
  await verifyReleaseSearch();
  await verifyRss();
  await page.setViewportSize({width:390,height:844});
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'RSS receipts must wrap at mobile width');
  if(process.env.UI_SCREENSHOT)await page.screenshot({path:`${process.env.UI_SCREENSHOT}.rss.png`,fullPage:true});
  await page.setViewportSize({width:1280,height:720});
  await verifyMetadataRefresh();
  await verifyBlocklist();
  await verifyClearBlocklist();
  await verifyDownloadProcessing();
  await verifySearchGrab({tv,movies});
  await verifyNaming();
  await page.setViewportSize({width:390,height:844});
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), 'Mobile viewport must not overflow');
  if (process.env.UI_SCREENSHOT) await page.screenshot({path:process.env.UI_SCREENSHOT, fullPage:true});
  assert.deepEqual(errors, []);
  console.log('PASS: scratch-only browsing, scoped root/profile setup, missing and created folders, offline and committed add reconciliation, both-domain add/monitor/import, typed ID collision, reload, stale lookup, lost-response reconciliation, provider create/edit/test/credentials/revision conflict/reload, explicit activation, wrong category and later-page selection, Activity scoped refresh/retry/cancel/history/schedules, metadata typed refresh/preservation/uncertainty/cancellation/retry, imported blocklist filters/identity/privacy/single-bulk removal/replay, whole-domain clear confirmation/cancel/unknown-response/both-domain completion/replay, profile assignment/reload and release decisions/policies/RSS rejection/schedule/request loss in both domains, default inherited RSS imports (TV copy and movie replacement copy), missing-mapping retry, failed replacement preservation, same-operation resume/uncertain writes, master-off linked recovery, retained recovery feedback, both-domain automatic/interactive search, exact grab and default periodic imports, lost create/grab reply readback and retained history, receipt reload and typed file readback, naming fresh-install defaults/live preview/save round trip in both domains and a real rejected validation error, mobile overflow and browser errors');
} catch (error) {
  console.error('Browser errors:',errors);
  if(process.env.UI_SCREENSHOT)await page.screenshot({path:process.env.UI_SCREENSHOT,fullPage:true});
  throw error;
} finally { await browser.close(); }
