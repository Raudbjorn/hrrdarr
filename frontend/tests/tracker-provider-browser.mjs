import { watchConfirms } from './playwright.mjs';
// Owned library_ui_fixture + in-process fake trackers on 127.0.0.1:0 only; never a live tracker.
// Drives the real ProviderPanel against real provider endpoints for the tracker indexers.
import assert from 'node:assert/strict';
import { navigate } from './workspace.mjs';
import {createServer} from 'node:http';
import {join} from 'node:path';
import {screenshotDir} from './screenshots.mjs';
const { launchChromium } = await import('./playwright.mjs');
const origin=process.env.UI_URL;assert.equal(new URL(origin).hostname,'127.0.0.1');
const fixture=JSON.parse(process.env.UI_FIXTURE_JSON);assert.equal(new URL(fixture.api).hostname,'127.0.0.1');
// Screenshot directory comes from ./screenshots.mjs, independent of cwd.
const screenshotDirectory=await screenshotDir('tracker-provider');
const screenshotRun=`${Date.now()}-${process.pid}`,screenshots=[];

const USER='hd-browser-user',PASSKEY='hd-browser-passkey-7c1d',COOKIE='nyaa-cookie-secret-3f9a';
const FEED_COOKIE='sid=feed-browser-74cd',tokens={tv:'private-tv-92a',movies:'private-film-5eb'};
const secrets=[PASSKEY,COOKIE,FEED_COOKIE,...Object.values(tokens)];
const redacted=text=>secrets.reduce((value,secret)=>value.replaceAll(secret,'[redacted]'),text);
const seen=[];
const server=createServer((request,response)=>{
 const chunks=[];request.on('data',c=>chunks.length<64&&chunks.push(c));
 request.on('end',()=>{
  const url=new URL(request.url,'http://127.0.0.1');let body=null;try{body=JSON.parse(Buffer.concat(chunks).toString('utf8'));}catch{}
  const domain=Object.keys(tokens).find(key=>url.searchParams.get('token')===tokens[key]);
  const feedAuth=!!domain&&request.headers.cookie===FEED_COOKIE;
  seen.push({method:request.method,path:url.pathname,queryKeys:[...url.searchParams.keys()],domain,feedAuth,
   accountAuth:body?.username===USER&&body?.passkey===PASSKEY,nyaaAuth:request.headers.cookie===COOKIE,
   categories:body?.category,codecs:body?.codec,mediums:body?.medium});
  if(url.pathname==='/generic'){
   if(!feedAuth){response.writeHead(403);return response.end('invalid cookie or scope');}
   const title=domain==='tv'?'Browser.Show.S01E01.1080p.WEB-DL':'Browser.Film.2025.1080p.WEB-DL';
   response.writeHead(200,{'content-type':'application/rss+xml'});
   return response.end(`<rss version="2.0" xmlns:torrent="http://xmlns.ezrss.it/0.1/"><channel><title>Fixture</title><item><title>${title}</title><guid>fixture-${domain}</guid><pubDate>Thu, 02 Jan 2025 12:00:00 +0000</pubDate><enclosure url="${base}/${domain}.torrent" length="123456789" type="application/x-bittorrent"/><torrent:seeds>12</torrent:seeds></item></channel></rss>`);
  }
  if(url.pathname==='/hdbits/api/torrents'){
   response.writeHead(200,{'content-type':'application/json'});
   const tv=body?.category?.includes(2);
   return response.end(JSON.stringify({status:0,data:[{id:tv?102:101,name:tv?'Browser.Show.S01E01.1080p.WEB-DL':'Browser.Movie.2024.1080p.BluRay.x264-GRP',size:1073741824,utadded:1704110400,seeders:42,leechers:3,times_completed:9,imdb:{id:1234567},type_category:tv?2:1}]}));
  }
  if(url.pathname==='/nyaa/'){
   response.writeHead(200,{'content-type':'application/rss+xml'});
   return response.end('<?xml version="1.0"?><rss version="2.0" xmlns:nyaa="https://nyaa.si/xmlns/nyaa"><channel><title>Nyaa</title><item><title>[Grp] Browser Anime - 01 [1080p]</title><link>http://127.0.0.1/dl/1.torrent</link><guid isPermaLink="false">n1</guid><pubDate>Mon, 01 Jan 2024 12:00:00 -0000</pubDate><nyaa:seeders>12</nyaa:seeders><nyaa:leechers>1</nyaa:leechers><nyaa:size>700 MiB</nyaa:size></item></channel></rss>');
  }
  response.writeHead(404);response.end('not found');
 });
});
await new Promise((ok,fail)=>{server.once('error',fail);server.listen(0,'127.0.0.1',ok);});
const port=server.address().port,base=`http://127.0.0.1:${port}`;

const browser=await launchChromium();
const page=await browser.newPage({viewport:{width:1280,height:900}});page.setDefaultTimeout(20000);
const errors=[];page.on('pageerror',error=>errors.push(error.message));
let discardOptions=false;
void watchConfirms(page, message => {
 if(discardOptions&&message.includes('Discard unsaved indexer options')){discardOptions=false;return true;}
 errors.push(`Unexpected dialog: ${message}`);return false;
});
const leaks=[],inspections=[],optionRequests=[];
page.on('response',response=>{
 const {pathname}=new URL(response.url());
 if(!pathname.startsWith('/api/'))return;
 if(pathname.endsWith('/config/indexer'))optionRequests.push([response.request().method(),pathname,response.status()]);
 inspections.push(response.text().then(text=>{
  if(secrets.some(s=>text.includes(s)||response.url().includes(s)))leaks.push(pathname);
 },()=>leaks.push(`unreadable response at ${pathname}`)));
});
const editor=page.getByRole('article',{name:'Provider editor'});
async function screenshot(name){const path=join(screenshotDirectory,`tracker-${name}-${screenshotRun}.png`);await page.screenshot({path,fullPage:true});screenshots.push(path);}
async function api(method,path,data,status=200){const r=await page.request[method](origin+path,{...(data===undefined?{}:{data}),timeout:40000});const text=await r.text();assert.ok(!secrets.some(s=>text.includes(s)),`Secret echoed by ${path}`);assert.equal(r.status(),status,text);return status===204?null:JSON.parse(text);}
async function until(read,accept,label,timeoutMs=30000){const end=Date.now()+timeoutMs;let last;while(Date.now()<end){last=await read();if(accept(last))return last;await page.waitForTimeout(100);}assert.fail(`${label}: ${JSON.stringify(last)}`);}
async function ready(locator){await locator.waitFor();await until(()=>locator.isEnabled(),Boolean,'Control remained disabled');}
const SELECTS=new Set(['Provider type','Credential action']);
const field=label=>SELECTS.has(label)?editor.getByLabel(new RegExp(`^${label}`)):editor.getByLabel(label,{exact:true});
async function newProvider(type,name,endpoint){
 await navigate(page, 'Providers');
 await ready(page.getByRole('button',{name:'New provider',exact:true}));await page.getByRole('button',{name:'New provider',exact:true}).click();
 await field('Provider type').selectOption(type);await field('Name').fill(name);await field('Endpoint').fill(endpoint);
}
const choice=(group,name)=>editor.getByRole('group',{name:group,exact:true}).getByRole('checkbox',{name,exact:true});
async function save(provider=null,enable=false){
 const button=editor.getByRole('button',{name:enable?'Save and enable':'Save disabled',exact:true});await ready(button);
 const path=provider?`/api/v1/providers/${provider.id}`:'/api/v1/providers';
 const saved=page.waitForResponse(r=>r.request().method()===(provider?'PUT':'POST')&&new URL(r.url()).pathname===path);
 await button.click();const response=await saved;assert.equal(response.status(),provider?200:201,redacted(await response.text()));
 if(provider)assert.ok(!('credentials' in response.request().postDataJSON()),'An edit must omit preserved credentials');
 const result=await response.json();
 await editor.getByText(new RegExp(`^Saved revision ${result.revision}\\.`)).waitFor();
 await ready(field('Name'));return result;
}
async function probe(provider,draft=false){
 const button=editor.getByRole('button',{name:draft?'Test draft':'Test saved provider',exact:true});
 const path=draft?'/api/v1/providers/test-draft':`/api/v1/providers/${provider.id}/test`;
 for(let attempt=0;attempt<40;attempt++){
  await ready(button);
  const reply=page.waitForResponse(r=>new URL(r.url()).pathname===path&&r.request().method()==='POST');
  await button.click();const response=await reply;const body=await response.json();
  if(response.status()===429&&body.error?.code==='provider_busy'){await page.waitForTimeout(250);continue;}
  assert.equal(response.status(),200,redacted(JSON.stringify(body)));
  if(draft){
   assert.deepEqual(body.source,provider?{id:provider.id,revision:provider.revision}:null);
   if(provider)assert.ok(!('credentials' in response.request().postDataJSON().config));
  }else{
   assert.equal(body.provider_id,provider.id);assert.equal(body.revision,provider.revision);
  }
  await editor.getByRole('heading',{name:'Connection test result'}).waitFor();
  await ready(button);return body.result;
 }
 assert.fail('Provider test stayed busy');
}
async function probeFeed(provider,draft=false){
 const start=seen.length;
 const result=await probe(provider,draft);
 assert.deepEqual(result.domains.map(({media_type,parsed,rejected})=>[media_type,parsed,rejected]),[['tv',1,0],['movies',1,0]]);
 assert.deepEqual(seen.slice(start).map(r=>[r.method,r.path,r.domain,r.feedAuth,r.queryKeys]),[
  ['GET','/generic','tv',true,['token']],['GET','/generic','movies',true,['token']]
 ]);
}

async function scopedOptions(){
 // Create disabled settings against loopback. Changing a draft type must reset its filters.
 const start=seen.length;
 await newProvider('filelist','FileList options',`${base}/filelist/api.php`);
 await field('Movie scope').check();
 await field('TV category ids').fill('');await field('TV anime category IDs').fill('24, 15');
 await field('Movie category ids').fill('4, 19');await choice('Movie required flags','Internal').check();
 await field('Credential action').selectOption('replace');await field('Username').fill(USER);await field('Passkey').fill(PASSKEY);
 const fileList=await save();
 assert.deepEqual(fileList.settings.tv.categories,[]);assert.deepEqual(fileList.settings.tv.anime_categories,[24,15]);
 assert.deepEqual(fileList.settings.movies.categories,[4,19]);assert.deepEqual(fileList.settings.movies.required_flags,[32]);
 assert.ok(!('anime_categories' in fileList.settings.movies));
 assert.equal(await field('TV anime category IDs').inputValue(),'24, 15');

 await newProvider('fanzub','Fanzub options',`${base}/fanzub/rss`);
 assert.equal(await field('Movie scope').isDisabled(),true);
 await field('TV search anime by season and episode').check();
 const fanzub=await save();assert.equal(fanzub.settings.tv.anime_standard_format_search,true);

 await newProvider('iptorrents','TorrentPotato options',`${base}/potato/`);
 for(const type of ['iptorrents','nyaa','passthepopcorn','torrentpotato']){
  await field('Provider type').selectOption(type);await field('Movie scope').check();
  assert.equal(await choice('Movie required flags','Scene').isChecked(),false,`${type} inherited a flag from another provider`);
  await choice('Movie required flags','Scene').check();
 }
 await field('Credential action').selectOption('replace');
 assert.equal(await field('User (optional)').inputValue(),'');await field('Passkey').fill(PASSKEY);
 const potato=await save();
 assert.equal(potato.has_credentials,true);assert.equal(potato.settings.tv,null);assert.deepEqual(potato.settings.movies.required_flags,[128]);

 await newProvider('newznab','Torznab options',`${base}/torznab`);
 await field('Movie scope').check();
 assert.equal(await field('TV minimum seeders').count(),0);assert.equal(await field('Movie minimum seeders').count(),0);
 assert.equal(await editor.getByRole('group',{name:'Movie required flags'}).count(),0);
 await field('Provider type').selectOption('torznab');await field('TV scope').check();await field('Movie scope').check();
 await field('TV categories').fill('5030');await field('Movie categories').fill('2000');
 await field('TV minimum seeders').fill('0');await field('Movie minimum seeders').fill('7');
 await choice('Movie required flags','Double upload').check();
 await field('Credential action').selectOption('replace');await field('API key').fill(PASSKEY);
 const torznab=await save();
 assert.equal(torznab.settings.tv.minimum_seeders,0);assert.equal(torznab.settings.movies.minimum_seeders,7);
 assert.deepEqual(torznab.settings.movies.required_flags,[4]);
 await field('TV minimum seeders').fill('');await choice('Movie required flags','Double upload').uncheck();
 const cleared=await save(torznab);
 assert.ok(!('minimum_seeders' in cleared.settings.tv));assert.ok(!('required_flags' in cleared.settings.movies));
 assert.equal(cleared.settings.movies.minimum_seeders,7);
 assert.equal(seen.length,start,'Saving provider options must not contact trackers');
}
async function globalOptions(){
 const options=page.getByRole('region',{name:'Global indexer options',exact:true});
 const domain=options.getByRole('combobox',{name:'Indexer library'});
 const age=options.getByLabel('Minimum age (minutes)'),retention=options.getByLabel('Retention (days)'),size=options.getByLabel('Maximum size (MiB)');
 const flags=options.getByLabel('Prefer releases with indexer flags'),subs=options.getByLabel('Allow hardcoded subtitles'),whitelist=options.getByLabel('Allowed hardcoded subtitle tags');
 const path=media=>`/api/v1/${media}/config/indexer`;
 const saveOptions=async media=>{
  const response=page.waitForResponse(r=>r.request().method()==='PUT'&&new URL(r.url()).pathname===path(media));
  await options.getByRole('button',{name:'Save indexer options'}).click();
  const saved=await response;assert.equal(saved.status(),200,await saved.text());
  await ready(age);
  return api('get',path(media));
 };
 assert.deepEqual(optionRequests,[],'Global settings should load only on demand');
 await page.getByText('Global indexer options',{exact:true}).click();await ready(age);
 assert.equal(await domain.inputValue(),'tv');assert.equal(await flags.count(),0);assert.equal(await subs.count(),0);assert.equal(await whitelist.count(),0);
 await age.fill('10');await retention.fill('720');await size.fill('2048');
 const tv=await saveOptions('tv');
 assert.equal(tv.minimum_age_minutes,10);assert.equal(tv.retention_days,720);assert.equal(tv.maximum_size_mib,2048);
 assert.equal(tv.prefer_indexer_flags,false);assert.equal(tv.allow_hardcoded_subs,false);assert.equal(tv.whitelisted_hardcoded_subs,'');
 await domain.selectOption('movies');await ready(flags);
 await age.fill('0');await retention.fill('900');await size.fill('8192');
 await flags.check();await subs.uncheck();await whitelist.fill('KORSUB,,ENGSUB');
 await options.getByRole('button',{name:'Save indexer options'}).click();
 await options.getByRole('alert').filter({hasText:/subtitle tags/}).waitFor();
 assert.equal(optionRequests.filter(([method])=>method==='PUT').length,1,'Invalid movie options must not be sent');
 await whitelist.fill('KORSUB,ENGSUB');
 const movies=await saveOptions('movies');
 assert.equal(movies.minimum_age_minutes,0);assert.equal(movies.retention_days,900);assert.equal(movies.maximum_size_mib,8192);
 assert.equal(movies.prefer_indexer_flags,true);assert.equal(movies.allow_hardcoded_subs,false);assert.equal(movies.whitelisted_hardcoded_subs,'KORSUB,ENGSUB');
 await domain.selectOption('tv');await ready(age);assert.equal(await age.inputValue(),'10');assert.equal(await size.inputValue(),'2048');
 assert.equal(await whitelist.count(),0);assert.deepEqual(await api('get',path('tv')),tv);
 await domain.selectOption('movies');await ready(flags);
 assert.equal(await flags.isChecked(),true);assert.equal(await whitelist.inputValue(),'KORSUB,ENGSUB');
 // An independent writer wins the revision. The stale form must not replay the PUT.
 const newer=await api('put',path('movies'),{...movies,maximum_size_mib:16384});
 await size.fill('4096');
 const saveButton=options.getByRole('button',{name:'Save indexer options'});
 await saveButton.click();await options.getByRole('alert').filter({hasText:/changed elsewhere/}).waitFor();
 assert.equal(await saveButton.isDisabled(),true);assert.equal(await size.inputValue(),'4096');
 discardOptions=true;
 await options.getByRole('button',{name:'Reload indexer options'}).click();await ready(size);
 assert.equal(await size.inputValue(),'16384');assert.deepEqual(await api('get',path('movies')),newer);
 assert.deepEqual(optionRequests,[['GET',path('tv'),200],['PUT',path('tv'),200],['GET',path('movies'),200],['PUT',path('movies'),200],
  ['GET',path('tv'),200],['GET',path('movies'),200],['PUT',path('movies'),409],['GET',path('movies'),200]]);
}
try{
 await page.goto(origin);
 // 1. HDBits: account credentials, movie + TV scopes, category ids and minimum seeders.
 await newProvider('hdbits','HDBits browser',`${base}/hdbits/api/torrents`);
 assert.equal(await field('TV interactive search').isChecked(),true,'Searchable trackers default search flags on');
 await field('Movie scope').check();await field('Movie minimum seeders').fill('5');await field('Movie category ids').fill('1');
 assert.equal(await field('TV category ids').inputValue(),'2, 3');
 await choice('TV codecs','H.264').check();await choice('TV mediums','WEB-DL').check();
 await choice('Movie codecs','HEVC').check();await choice('Movie mediums','Remux').check();
 await choice('Movie required flags','Freeleech').check();
 await field('Credential action').selectOption('replace');await field('Username').fill(USER);await field('Passkey').fill(PASSKEY);
 await screenshot('hdbits-draft');
 const hd=await save();
 assert.equal(hd.enabled,false);assert.equal(hd.settings.implementation,'hdbits');assert.equal(hd.has_credentials,true);
 const stored=await api('get',`/api/v1/providers/${hd.id}`);
 assert.equal(stored.settings.movies.minimum_seeders,5);assert.deepEqual(stored.settings.movies.categories,[1]);assert.equal(stored.settings.tv.minimum_seeders??null,null);
 assert.equal(await editor.getByLabel('Passkey',{exact:true}).count(),0,'Passkey must not be prefilled after save');
 assert.deepEqual(stored.settings.movies.required_flags,[1]);
 assert.ok(!('required_flags' in stored.settings.tv));
 await probe(hd);
 assert.deepEqual(seen.map(r=>[r.method,r.path,r.accountAuth,r.queryKeys,r.categories,r.codecs,r.mediums]),[
  ['POST','/hdbits/api/torrents',true,[],[2,3],[1],[6]],
  ['POST','/hdbits/api/torrents',true,[],[1],[5],[5]]
 ]);
 await screenshot('hdbits-tested');
 // 2. Nyaa: feed cookie, private query options and TV numbering.
 await newProvider('nyaa','Nyaa browser',`${base}/nyaa/`);
 assert.equal(await editor.getByLabel('Movie category ids',{exact:true}).count(),0,'Nyaa has no category selector');
 await field('TV search anime by season and episode').check();
 await field('Credential action').selectOption('replace');await field('Cookie (optional)').fill(COOKIE);
 await field('TV feed parameters (name=value per line)').fill('c=1_2\nf=0');
 const nyaa=await save();assert.equal(nyaa.settings.implementation,'nyaa');
 assert.equal(nyaa.settings.tv.anime_standard_format_search,true);
 await probe(nyaa);
 assert.ok(seen.some(r=>r.path==='/nyaa/'&&r.nyaaAuth),'Feed cookie was sent from the sealed bundle');
 await screenshot('nyaa-tested');
 // 3. One RSS feed, two independent policies, distinct private parameters and a shared write-only cookie.
 await newProvider('torrentrss','Generic browser feed',`${base}/generic`);
 await field('Movie scope').check();
 for(const label of ['TV','Movie']){
  assert.equal(await field(`${label} allow zero-size releases`).isChecked(),false);
  for(const unsupported of ['automatic search','interactive search','category ids'])assert.equal(await field(`${label} ${unsupported}`).count(),0);
 }
 await field('TV allow zero-size releases').check();
 await field('TV minimum seeders').fill('0');await field('Movie minimum seeders').fill('3');
 await choice('Movie required flags','Freeleech').check();await choice('Movie required flags','Scene').check();
 await field('Credential action').selectOption('replace');
 const cookie=field('Cookie (optional)');
 assert.equal(await cookie.getAttribute('type'),'password');await cookie.fill(FEED_COOKIE);
 await field('TV feed parameters (name=value per line)').fill(`token=${tokens.tv}`);
 await field('Movie feed parameters (name=value per line)').fill(`token=${tokens.movies}`);
 await probeFeed(null,true);
 assert.ok(!(await api('get','/api/v1/providers')).items.some(p=>p.name==='Generic browser feed'),'Testing a draft must not save it');
 const feed=await save();
 assert.equal(feed.enabled,false);assert.equal(feed.has_credentials,true);assert.equal(await cookie.count(),0);
 assert.deepEqual(feed.settings.tv,{enable_rss:true,minimum_seeders:0,allow_zero_size:true});
 assert.deepEqual(feed.settings.movies,{enable_rss:true,minimum_seeders:3,allow_zero_size:false,required_flags:[1,128]});
 await probeFeed(feed);
 const before=await api('get',`/api/v1/providers/${feed.id}`);
 assert.equal(before.enabled,false);assert.equal(before.test_status,'success');
 await editor.getByRole('button',{name:'Reload saved provider',exact:true}).click();await ready(field('Name'));
 assert.equal(await field('Credential action').inputValue(),'preserve');
 assert.equal(await field('TV allow zero-size releases').isChecked(),true);
 assert.equal(await field('Movie allow zero-size releases').isChecked(),false);
 assert.equal(await choice('Movie required flags','Scene').isChecked(),true);
 await field('Credential action').selectOption('replace');
 assert.ok(await cookie.inputValue()==='','Stored cookie must never be prefilled');
 for(const label of ['TV','Movie'])assert.ok(await field(`${label} feed parameters (name=value per line)`).inputValue()==='');
 await field('Credential action').selectOption('preserve');
 await field('TV minimum seeders').fill('4');await field('Movie allow zero-size releases').check();
 await probeFeed(feed,true);
 assert.deepEqual((await api('get',`/api/v1/providers/${feed.id}`)).settings,before.settings);
 const enabled=await save(feed,true);
 assert.equal(enabled.revision,feed.revision+1);assert.equal(enabled.has_credentials,true);assert.equal(enabled.enabled,true);
 await probeFeed(enabled);
 const after=await api('get',`/api/v1/providers/${feed.id}`);
 assert.deepEqual(after.settings.tv,{...before.settings.tv,minimum_seeders:4});
 assert.deepEqual(after.settings.movies,{...before.settings.movies,allow_zero_size:true});
 assert.equal(after.last_test.revision,enabled.revision);assert.equal(after.test_status,'success');
 await screenshot('generic-enabled');
 await scopedOptions();
 await globalOptions();
 const list=await api('get','/api/v1/providers');
 assert.ok(['hdbits','nyaa','torrentrss'].every(i=>list.items.some(p=>p.settings.implementation===i)));
 await Promise.all(inspections);
 assert.deepEqual(leaks,[],'Secret leaked into an API response or URL');assert.deepEqual(errors,[]);
 console.log(JSON.stringify({screenshots,requests:seen,optionRequests}));
 console.log('PASS Tracker ProviderPanel: HDBits filters, anime numbering and categories, passkey-only TorrentPotato, torrent-only flags and seeder limits, both-domain RSS cookie retention and global indexer options.');
}catch(error){console.error('PAGESTATE',redacted((await page.locator('body').innerText().catch(()=>'')).slice(0,8000)));console.error('SEEN',JSON.stringify(seen.slice(-20)));throw error;}
finally{try{await browser.close();}finally{const closed=new Promise(done=>server.close(()=>done()));server.closeAllConnections();await closed;}}
