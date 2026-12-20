import assert from 'node:assert/strict';
import {launchChromium} from './playwright.mjs';
const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage({viewport:{width:390,height:844},timezoneId:'UTC'});
  page.setDefaultTimeout(7000);
  const errors=[],writes=[],queries=[];
  page.on('pageerror',error=>errors.push(error.message));
  const id='11111111-1111-4111-8111-111111111111';
  const list=items=>({items,offset:0,total:items.length,limit:50});
  const history=[1,2].map(n=>({origin:'source_snapshot',id:{application:'sonarr',fingerprint:'f'.repeat(64),source_id:n},
    event_type:n===1?'file_renamed':'grabbed',source_event_type:n===1?6:1,target:{media_type:'episode',id:n},
    occurred_at:'2026-01-02T03:04:05Z',source_title:null,download_id:null,quality:{quality_id:n,revision:null},languages:[n]}));
  await page.route('**/api/**',route=>{
    const request=route.request();

    const {pathname:path,searchParams:query}=new URL(request.url());
    const domain=path.split('/')[3];
    if(request.method()!=='GET')writes.push({method:request.method(),path,body:request.postDataJSON()});
    const paginate=items=>{
      const offset=Number(query.get('offset')||0), limit=Number(query.get('limit')||50);
      queries.push({path,...Object.fromEntries(query)});
      return {items:items.slice(offset,offset+limit),offset,total:items.length,limit};
    };
    const fulfill=json=>route.fulfill({json});
    if(path.endsWith('/tags'))return fulfill([{id:1,media_type:domain,label:domain+' favorite'}]);
    if(path.endsWith('/calendar'))return fulfill({...list(domain==='movies'?[{
      event_id:'premiere',target:{media_type:'movie',id:1},title:'Winter Moon',date:new Date().toISOString().slice(0,10),
      release_type:'digital',monitored:true,has_file:false}]:[]),media_type:domain,diagnostics:{}});
    if(path.endsWith('/episodes/monitor')){
      const input=request.postDataJSON();
      return fulfill(input.episode_ids.map(id=>({id,series_id:1,monitored:input.monitored})));
    }
    if(path.includes('/wanted/')){
      const monitored=query.get('monitored'),sort=query.get('sort'),direction=query.get('direction');
      const rows=domain==='tv'&&monitored==='all'?Array.from({length:28},(_,i)=>({
        target:{media_type:'episode',id:i+1},series_title:'Show',season:1,number:i+1,
        title:'Episode '+(i+1),series_monitored:true,monitored:true,effective_monitored:true,
        air_date_utc:null,last_search_time:null,scene_season_number:null,scene_episode_number:null,
      })):[];
      if(direction==='desc')rows.reverse();
      return fulfill({...paginate(rows),kind:path.split('/').pop(),media_type:domain,monitored,sort,direction,diagnostics:{}});
    }
    if(path.endsWith('/history')){
      const rows=history.filter(row=>
        (!query.has('quality_id')||row.quality.quality_id===Number(query.get('quality_id'))) &&
        (!query.has('source_event')||row.event_type===query.get('source_event')));
      return fulfill(paginate(rows));
    }
    if(path.endsWith('/providers'))return fulfill(list(query.has('enabled_clients')?[{id,name:'Client',revision:1,settings:{tv:{},movies:{}}}]:[]));
    if(path.endsWith('/queue')){
      const media_type=query.get('media_type');
      const rows=Array.from({length:27},(_,i)=>({download:{hash:String(i+1),name:media_type+' download '+(i+1),
        category:'sample',status:'downloading',progress:(i+1)/30,domain:media_type}}))
        .filter(row=>!query.has('q')||row.download.name.includes(query.get('q')));
      if(query.get('descending')==='true')rows.reverse();
      return fulfill({...paginate(rows),
        observed_at:1,provider_revision:1,target:{provider_id:id,media_type}});
    }
    if(path.endsWith('/tv/series'))return fulfill(list([]));
    return route.fulfill({status:404,json:{}});
  });
  const narrow=async()=>assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),page.url());
  const button=name=>page.getByRole('button',{name,exact:true});
  await page.goto(origin+'/#/calendar');
  await page.getByText('Winter Moon',{exact:true}).first().waitFor();
  await page.getByLabel('Search visible titles').fill('sun');
  await page.getByText(/Nothing scheduled/).waitFor();
  await page.getByLabel('Search visible titles').fill('');
  await page.locator('summary').filter({hasText:'TV tags'}).press('Enter');
  const tagRead=page.waitForRequest(req=>req.url().includes('/tv/calendar?')&&new URL(req.url()).searchParams.get('tags')==='1');
  await page.getByLabel('tv favorite').press('Space');
  await tagRead;
  assert.equal(new URL(await page.getByLabel('TV feed link').inputValue()).searchParams.get('tags'),'1');
  assert.equal(new URL(await page.getByLabel('Movies feed link').inputValue()).searchParams.has('tags'),false);
  await narrow();

  await page.goto(origin+'/#/wanted/missing');
  await page.getByLabel('Monitoring filter').selectOption('all');
  await page.getByLabel('Page size',{exact:true}).selectOption('25');
  await page.getByLabel('Sort direction',{exact:true}).selectOption('desc');
  await page.getByText('Saved Wanted filters',{exact:true}).press('Enter');
  await page.getByLabel('Wanted filter name',{exact:true}).fill('All missing');
  await button('Save filters').click();
  await button('Next Wanted page').click();
  await page.getByText(/Showing 26–28 of 28 missing episodes/).waitFor();
  // At phone width the first Wanted cell has a separate background in light mode.
  await page.evaluate(()=>document.documentElement.dataset.theme='dark');
  assert.ok(await page.getByRole('table',{name:'Missing episodes'}).locator('tbody td').first().evaluate(cell=>
    getComputedStyle(cell).backgroundColor===getComputedStyle(cell.closest('table')).backgroundColor &&
    getComputedStyle(cell).color===getComputedStyle(document.body).color));
  await page.evaluate(()=>delete document.documentElement.dataset.theme);
  await page.getByLabel('Wanted filter name',{exact:true}).fill('  all missing  ');
  await button('Save filters').click();
  await page.getByText(/already in use/).waitFor();
  await button('Reset filters').click();
  await button('Apply saved filters').click();
  await page.getByText(/Showing 1–25 of 28 missing episodes/).waitFor();
  assert.equal(await page.getByLabel('Sort direction',{exact:true}).inputValue(),'desc');
  assert.equal(queries.filter(q=>q.path.includes('/wanted/')).at(-1).offset,'0');
  await button('Select all 28 matches').press('Enter');
  await page.getByText(/28 selected across all pages/).waitFor();
  await button('Next Wanted page').click();
  await page.getByText(/Showing 26–28 of 28 missing episodes/).waitFor();
  await button('Unmonitor selected').click();
  await page.getByText(/Unmonitored 28 episodes/).waitFor();
  assert.deepEqual(writes,[{method:'PUT',path:'/api/v1/episodes/monitor',
    body:{episode_ids:Array.from({length:28},(_,i)=>i+1),monitored:false}}]);
  writes.length=0;
  assert.equal(await page.getByLabel('Monitoring filter').inputValue(),'all');
  await page.getByRole('navigation',{name:'Wanted media type'}).getByText('Movies').click();
  await button('Apply saved filters').click();
  await page.getByText('No saved filters for this list.').waitFor();
  await narrow();

  await page.goto(origin+'/#/activity/history');
  await page.getByLabel('Recorded quality contains').fill('ID 2');
  assert.equal(await page.getByRole('heading',{name:'History',exact:true}).count(),1);
  await page.getByText('1 of 2 events on this page match.').waitFor();
  await page.getByLabel('Recorded languages contain').fill('ID 1');
  await page.getByText('0 of 2 events on this page match.').waitFor();
  await button('Clear page filters').click();
  await page.getByRole('combobox',{name:'Event type'}).selectOption({index:1});
  await page.getByText('1 of 2 events on this page match.').waitFor();
  await narrow();

  await page.goto(origin+'/#/activity/queue');
  await page.getByLabel('Queue media').selectOption('tv');
  await page.getByRole('rowheader',{name:/tv download/}).first().waitFor();
  assert.equal(await page.getByRole('rowheader',{name:/movies download/}).count(),0);
  await page.getByLabel('Search client downloads').fill('tv download');
  await page.getByText('Showing 1–25 of 27 matching downloads.').waitFor();
  await page.getByLabel('Sort downloads by').selectOption('progress');
  await page.getByLabel('Download order').selectOption('desc');
  await page.getByText('Saved Queue filters',{exact:true}).press('Enter');
  await page.getByLabel('Queue filter name',{exact:true}).fill('By progress');
  await button('Save filters').click();
  await button('Next observations').click();
  await page.getByText('Showing 26–27 of 27 matching downloads.').waitFor();
  await page.getByLabel('Search client downloads').fill('absent');
  await page.getByText('No matching downloads for this client.').waitFor();
  await button('Apply saved filters').click();
  await page.getByText('Showing 1–25 of 27 matching downloads.').waitFor();
  const reopened=queries.filter(q=>q.path.endsWith('/queue')).at(-1);
  assert.equal(reopened.media_type,'tv');
  assert.equal(reopened.offset,'0');
  assert.equal(reopened.descending,'true');
  assert.equal(reopened.sort,'progress');
  assert.equal(reopened.q,'tv download');
  await narrow();
  await page.goBack();
  await page.getByText('1 of 2 events on this page match.').waitFor();
  assert.equal(new URL(page.url()).hash,'#/activity/history');
  await page.getByLabel('History order').selectOption('oldest');
  await page.getByLabel('Event origin').selectOption('source_snapshot');
  await page.getByLabel(/^Limit /).fill('1');
  await page.getByText('Saved History filters',{exact:true}).press('Enter');
  await page.getByLabel('History filter name',{exact:true}).fill('Oldest snapshots');
  await button('Save filters').click();
  await button('Apply filters').click();
  await page.getByText('Showing 1–1 of 2',{exact:true}).waitFor();
  await button('Next page').click();
  await page.getByText('Showing 2–2 of 2',{exact:true}).waitFor();
  await page.reload();
  await page.getByText('Saved History filters',{exact:true}).press('Enter');
  await button('Apply saved filters').click();
  await page.getByText('Showing 1–1 of 2',{exact:true}).waitFor();
  const saved=queries.filter(q=>q.path.endsWith('/history')).at(-1);
  assert.equal(saved.offset,'0');
  assert.equal(saved.oldest_first,'true');
  assert.equal(saved.origin,'source_snapshot');
  await page.getByLabel('Snapshot quality ID').fill('2');
  await button('Apply filters').click();
  await page.getByText('Showing 1–1 of 1',{exact:true}).waitFor();
  await narrow();
  await page.setViewportSize({width:1440,height:900});
  await narrow();
  assert.deepEqual(writes,[]);
  assert.deepEqual(errors,[]);
} finally {await browser.close();}
