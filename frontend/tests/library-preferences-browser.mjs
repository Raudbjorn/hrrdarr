import assert from 'node:assert/strict';
import {launchChromium} from './playwright.mjs';

// Isolate startup ordering and ambiguous responses without a real metadata provider.
const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage();
  page.setDefaultTimeout(12000);
  const errors=[], requests=[];
  page.on('pageerror',e=>errors.push(e.message));
  const defaults={layout:'table',sort:'title',descending:false,limit:25,filters:[]};
  const settings={revision:1,library:{default_domain:'movies',tv:defaults,movies:{...defaults,layout:'posters'}}};
  const gate=Promise.withResolvers(), stalled=Promise.withResolvers();
  let mode='slow';
  await page.route('**/api/**',async route=>{
    const path=new URL(route.request().url()).pathname;
    if(path==='/api/v1/config/ui'){
      if(mode==='slow')await gate.promise;
      if(mode==='timeout')await stalled.promise;
      if(mode==='missing')return route.fulfill({status:404,json:{}});
      return route.fulfill({json:mode==='invalid'?{}:settings});
    }
    if(path==='/api/v1/metadata-refresh/commands'){
      const input=route.request().postDataJSON();
      requests.push(input);
      if(requests.length===2)return route.abort();
      return route.fulfill({json:{...input,id:'fixture-command'}});
    }
    if(['/api/v1/tv/series','/api/v1/movies'].includes(path)){
      const media_type=path.endsWith('movies')?'movies':'tv';
      const items=[1,2,3].map(id=>({id,media_type,title:media_type+' '+id,settings:{},statistics:{file_count:0,size_on_disk:0}}));
      return route.fulfill({json:{items,total:3,limit:25,offset:0}});
    }
    return route.fulfill({status:404,json:{}});
  });
  await page.goto(origin+'/#/movies');
  await page.getByText('Continue with defaults').waitFor();
  await page.evaluate(()=>location.hash='#/tv/series');
  await page.getByText('Continue with defaults').click();
  await page.getByLabel('Select tv 1').check();
  gate.resolve();
  for(const id of [2,3])await page.getByLabel('Select tv '+id).check();
  await page.getByText('Refresh selected metadata').click();
  await page.getByText(/Stopped at tv 2/).waitFor();
  assert.deepEqual(requests,[1,2].map(series_id=>({target:{media_type:'tv',series_id},priority:'normal'})));
  assert.equal(new URL(page.url()).hash,'#/tv/series');

  for(mode of ['missing','invalid','timeout']){
    await page.reload();
    await page.getByLabel('Select tv 1').waitFor();
    await page.getByRole('link',{name:'Reload UI settings'}).waitFor();
  }
  stalled.resolve();
  mode='ready';
  await page.getByRole('link',{name:'Reload UI settings'}).click();
  await page.getByRole('button',{name:'Reload UI settings'}).click();
  await page.getByText('Library preferences reloaded.').waitFor();
  await page.goto(origin+'/#/tv/series');
  await page.reload();
  await page.getByLabel('Select tv 1').waitFor();
  await page.goto(origin+'/#/movies');
  await page.getByRole('button',{name:'Posters',pressed:true}).waitFor();
  await page.getByLabel('Select movies 1').check();
  await page.getByText('Refresh selected metadata').click();
  await page.getByText(/1 of 1 movie metadata refresh requests confirmed/).waitFor();
  assert.deepEqual(requests.slice(2),[{target:{media_type:'movies',movie_id:1},priority:'normal'}]);
  assert.deepEqual(errors,[]);
} finally {await browser.close();}
