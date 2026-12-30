// Owned library_ui_fixture only. Keep commands queued without provider or download traffic.
import assert from 'node:assert/strict';
import {launchChromium} from './playwright.mjs';

const origin=process.env.UI_URL, fixture=JSON.parse(process.env.UI_FIXTURE_JSON);
for (const url of [origin,fixture.api,fixture.provider_origin]) assert.equal(new URL(url).hostname,'127.0.0.1');
const browser=await launchChromium();
const page=await browser.newPage();
page.setDefaultTimeout(10000);
const errors=[];
page.on('pageerror',e=>errors.push(e.message));
const panel=page.getByRole('region',{name:'Series searches',exact:true});
const button=name=>panel.getByRole('button',{name,exact:true});
const groups='/api/v1/tv/search/groups';
async function api(method,path,data,status=200) {
  const response=await page.request.fetch(origin+path,{method,data,timeout:10000});
  assert.equal(response.status(),status,`${method} ${path} returned ${response.status()}`);
  return status===204 ? null : response.json();
}
try {
  await api('POST','/api/fixture/stop-command-worker',undefined,204);
  const profile=domain=>api('POST',`/api/v1/${domain}/quality-profiles`,{
    name:`Group ${domain}`,items:[{kind:'quality',quality_id:4,allowed:true},{kind:'quality',quality_id:3,allowed:true}],
    policy:{upgrade_allowed:true,cutoff:{kind:'quality',quality_id:3},min_format_score:0,cutoff_format_score:0,
      min_upgrade_format_score:1,language_id:domain==='movies'?-1:null,format_items:[]}
  },201);
  const {series_id,episodes}=await api('POST','/api/fixture/wanted-seed',{
    tv_profile_id:(await profile('tv')).id,movie_profile_id:(await profile('movies')).id
  });
  const history=()=>api('GET',groups+'?series_id='+series_id);
  await page.goto(origin+'/#/tv/series/'+series_id);
  await panel.getByText('No recent searches for this series.').waitFor();
  await button('Search series').click();
  await panel.getByRole('alert').filter({hasText:'automatic TV indexer'}).waitFor();
  assert.deepEqual(await history(),[]);
  for (const settings of [
    {implementation:'qbittorrent',endpoint:fixture.provider_origin,tv:{category:'tv',imported_category:null,recent_priority:0,older_priority:0,tags:[]}},
    {implementation:'torznab',endpoint:fixture.provider_origin+'/torznab',tv:{categories:[5030],anime_categories:[]}}
  ]) {
    // A TV-only provider requires an explicit empty movie scope.
    await api('POST','/api/v1/providers',{name:'Group '+settings.implementation,enabled:true,priority:1,settings:{...settings,movies:null}},201);
  }

  // Drop one start before admission, then drop only the reply on explicit retry.
  const sent=[];
  await page.route('**'+groups,async route=>{
    if (route.request().method()!=='POST') return route.continue();
    sent.push(route.request().postDataJSON());
    if (sent.length===2) assert.equal((await route.fetch()).status(),202);
    await route.abort('failed');
  });
  await button('Search series').click();
  await button('Retry same request').waitFor();
  assert.equal(await button('Search series').isDisabled(),true);
  await page.reload();
  await button('Retry same request').click();
  await panel.getByText('Whole series · queued',{exact:true}).waitFor();
  assert.equal(sent.length,2);
  assert.deepEqual(sent[0],sent[1]);
  assert.equal(sent[0].series_id,series_id);
  assert.equal('season' in sent[0],false);
  await page.unroute('**'+groups);
  const [group]=await history();
  assert.equal(group.request_id,sent[0].request_id);
  const details=await api('GET',groups+'/'+group.id);
  const expected=[episodes.pilot,episodes.second,episodes.low].sort((a,b)=>a-b);
  assert.deepEqual(details.commands.map(row=>row.episode_id).sort((a,b)=>a-b),expected);

  const cancel='**'+groups+'/'+group.id+'/cancel';
  let cancellations=0;
  await page.route(cancel,async route=>{
    cancellations++;
    assert.equal((await route.fetch()).status(),200);
    await route.abort('failed');
  });
  await button('Cancel whole series search').click();
  await panel.getByText('Whole series · cancelled',{exact:true}).waitFor();
  assert.equal(cancellations,1);
  await panel.getByLabel('Search scope').selectOption({label:'Season 1'});
  await button('Search season').click();
  await panel.getByText('Season 1 · queued',{exact:true}).waitFor();
  await page.reload();
  await button('Cancel season 1 search').click();
  await panel.getByText('Season 1 · cancelled',{exact:true}).waitFor();
  const rows=await history();
  assert.equal(rows.length,2);
  assert.ok(rows.every(r=>r.status==='cancelled' && r.cancelled===expected.length));
  await panel.getByLabel('Search scope').selectOption({label:'Season 1'});
  await button('Interactive season search').click();
  const manual=panel.getByRole('region',{name:'Search and download'});
  await manual.getByLabel('Download search indexer').selectOption({label:'Group torznab'});
  const accepted=page.waitForResponse(r=>r.url().endsWith('/api/v1/search/commands')&&r.request().method()==='POST');
  await button('Search to choose a download').click();
  const response=await accepted;
  assert.equal(response.status(),202);
  const command=await response.json();
  assert.equal(command.mode,'interactive');
  assert.equal(command.season,1);
  assert.equal(command.target.id,episodes.pilot);
  const payload=response.request().postDataJSON();
  delete payload.season;
  await api('POST','/api/v1/search/commands',payload,409);
  assert.deepEqual(await history(),rows);
  assert.deepEqual(errors,[]);
  console.log('PASS actual series/season group HTTP admission, eligible membership, progress, cancellation, rejected missing source, reload, explicit same-key retry and lost response recovery. Worker stopped. No live dispatch.');
} finally {
  await browser.close();
}