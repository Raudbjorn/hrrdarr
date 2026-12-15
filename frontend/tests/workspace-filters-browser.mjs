import assert from 'node:assert/strict';
import {launchChromium} from './playwright.mjs';
const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage({viewport:{width:390,height:844},timezoneId:'UTC'});
  page.setDefaultTimeout(7000);
  const errors=[],writes=[];
  page.on('pageerror',error=>errors.push(error.message));
  const id='11111111-1111-4111-8111-111111111111';
  const list=items=>({items,offset:0,total:items.length,limit:50});
  const history=[1,2].map(n=>({origin:'source_snapshot',id:{application:'sonarr',fingerprint:'f'.repeat(64),source_id:n},
    event_type:n===1?'file_renamed':'grabbed',source_event_type:n===1?6:1,target:{media_type:'episode',id:n},
    occurred_at:'2026-01-02T03:04:05Z',source_title:null,download_id:null,quality:{quality_id:n,revision:null},languages:[n]}));
  await page.route('**/api/**',route=>{
    const request=route.request();
    if(request.method()!=='GET')writes.push(request.method());
    const {pathname:path,searchParams:query}=new URL(request.url());
    const domain=path.split('/')[3];
    const fulfill=json=>route.fulfill({json});
    if(path.endsWith('/tags'))return fulfill([{id:1,media_type:domain,label:domain+' favorite'}]);
    if(path.endsWith('/calendar'))return fulfill({...list(domain==='movies'?[{
      event_id:'premiere',target:{media_type:'movie',id:1},title:'Winter Moon',date:new Date().toISOString().slice(0,10),
      release_type:'digital',monitored:true,has_file:false}]:[]),media_type:domain,diagnostics:{}});
    if(path.includes('/wanted/'))return fulfill({...list([]),kind:path.split('/').pop(),media_type:domain,diagnostics:{}});
    if(path.endsWith('/history'))return fulfill(list(history));
    if(path.endsWith('/providers'))return fulfill(list(query.has('enabled_clients')?[{id,name:'Client',revision:1,settings:{tv:{},movies:{}}}]:[]));
    if(path.endsWith('/queue')){
      const media_type=query.get('media_type');
      return fulfill({...list([{download:{name:media_type+' download',category:'sample',status:'downloading',progress:.5,domain:media_type}}]),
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
  await page.getByText('Saved Wanted filters',{exact:true}).press('Enter');
  await button('Save filters').click();
  await button('Reset filters').click();
  await button('Apply saved filters').click();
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
  await page.getByRole('rowheader',{name:/tv download/}).waitFor();
  assert.equal(await page.getByRole('rowheader',{name:/movies download/}).count(),0);
  await page.getByLabel('Search this queue page').fill('absent');
  await page.getByText('No matching downloads on this page.').waitFor();
  await narrow();
  await page.goBack();
  await page.getByText('1 of 2 events on this page match.').waitFor();
  assert.equal(new URL(page.url()).hash,'#/activity/history');
  assert.deepEqual(writes,[]);
  assert.deepEqual(errors,[]);
} finally {await browser.close();}
