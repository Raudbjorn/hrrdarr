import { answerConfirm } from './playwright.mjs';
import assert from 'node:assert/strict';
import { catalogDirectory } from './workspace.mjs';
import {launchChromium} from './playwright.mjs';

// Run against built UI on loopback. All API traffic, including import recovery, is mocked.
const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage(), errors=[];
  page.setDefaultTimeout(4500);
  page.on('pageerror',error=>errors.push(error.message));
  const defaults={layout:'table',limit:25,filters:[],sort:'title',descending:false};
  const base='/api/v1/movies', existing={id:1,title:'Aurora',path:'/media/show',media_type:'movies',
    monitored:true,statistics:{file_count:1,size_on_disk:500},settings:{quality_profile_id:null},tag_ids:[]};
  const operationId='742bfdeb-9080-4584-8f19-7758246b877a';
  const receipt={version:2,entries:[{operationId,request:{target:{media_type:'movie',id:1},source:'/incoming/a',destination:'/media/show/a',mode:'copy'},
    label:'Retained film',owner:{domain:'movies',id:1},authorized:true,commands:[],admissionUncertain:false,executionUncertain:false,cancelUncertainIds:[]}]};
  let writes=0,hold=false,release,holdWrite=false,releaseWrite;
  const writeGate=new Promise(resolve=>{releaseWrite=resolve;});
  const gate=new Promise(resolve=>{release=resolve;});
  await page.route('**/api/**',async route=>{
    const req=route.request(),url=new URL(req.url()),path=url.pathname;
    const send=(json,status=200)=>route.fulfill({json,status});
    const list=items=>send({items,offset:0,total:items.length,limit:25});
    if(path==='/api/v1/config/ui')return send({revision:1,library:{default_domain:'movies',tv:defaults,movies:defaults}});
    if(path===base+'/editor'){
      if(holdWrite)await writeGate;
      if(++writes===1)return send({error:'Uncertain bulk write'},500);
      return send([{...existing,monitored:false}]);
    }
    if(path===base+'/lookup')return req.method()==='POST'?send({error:'Already added'},409):send([{...existing,external_id:10}]);
    if(path===base){
      if(hold)await gate;
      return list([existing]);
    }
    if(path===base+'/1'){if(hold)await gate;return send(existing);}
    if(path.endsWith('/tags'))return send([]);
    if(path.endsWith('/quality-profiles')||path.endsWith('/root-folders'))return list([]);
    return send({},404);
  });
  const button=name=>page.getByRole('button',{name,exact:true});
  const home=page.getByRole('link',{name:'Library',exact:true});
  const check=page.getByLabel('Select Aurora',{exact:true});
  await page.goto(origin+'/#/movies');

  // Titles in both layouts are links with an address, and a modified click leaves this page alone.
  const title=page.getByRole('link',{name:/^Aurora/});
  for(const layout of ['Posters','Table']){
    await button(layout).click();
    assert.equal(await title.getAttribute('href'),'#/movies/1',layout);
    const opened=page.context().waitForEvent('page');
    await title.click({modifiers:['ControlOrMeta']});
    const tab=await opened;
    await tab.waitForURL('**/#/movies/1');
    await tab.close();
    assert.equal(new URL(page.url()).hash,'#/movies',layout);
  }
  await check.check();
  const readback=page.waitForResponse(r=>new URL(r.url()).pathname===base);
  holdWrite=true;
  await button('Unmonitor selected').click();
  // A write in progress keeps this page, and says so instead of ignoring the click.
  await title.click();
  await page.getByText('A library change was still in progress',{exact:false}).waitFor();
  assert.equal(new URL(page.url()).hash,'#/movies');
  holdWrite=false;releaseWrite();
  await readback;
  await page.locator('aside[aria-label="Library collection"][aria-busy=false]').first().waitFor();
  await page.getByText('Uncertain bulk write',{exact:true}).waitFor();
  assert.ok(await check.isChecked(),'Readback keeps the failed selection available');

  // Hold both GETs until after the second write has updated the visible row.
  hold=true;
  const detail=page.waitForRequest(r=>new URL(r.url()).pathname===base+'/1');
  // Library titles are links (#327): they navigate, so new-tab clicks and address copying must work.
  await page.getByRole('link',{name:/Aurora/}).click();
  await detail;
  const collection=page.waitForRequest(r=>new URL(r.url()).pathname===base);
  await button('Refresh library').click();
  await collection;
  await check.check();
  await button('Unmonitor selected').click();
  const saved=page.getByRole('link',{name:/Aurora.*Unmonitored/});
  await saved.waitFor();
  hold=false;release();
  await button('Monitor movie').waitFor();
  await page.locator('aside[aria-label="Library collection"][aria-busy=false]').waitFor();
  assert.ok(await saved.isVisible(),'Old collection response must preserve the successful edit');
  assert.equal(writes,2);
  await home.click();
  await button("Monitor movie").waitFor({state:"hidden"});
  await button('Add movie').click();
  await home.click();
  await button('Add movie').click();
  await page.getByLabel('Search catalogue').fill('Aurora');
  await button('Search').click();
  await page.locator('.lookup-results button').click();
  await (await catalogDirectory(page)).fill('/media//show/');
  await button('Add to library').click();
  const conflict=page.getByRole('link',{name:'Open existing Aurora'});
  await conflict.waitFor();
  assert.equal(await conflict.getAttribute('href'),'#/movies/1');

  await home.click();
  await answerConfirm(page);
  await button("Add movie").waitFor();
  await page.evaluate(value=>localStorage.setItem('hrrdarr.import.collection.v2',JSON.stringify(value)),receipt);
  const recovery=page.waitForRequest(r=>r.url().endsWith('/manual-import/commands/reconcile'));
  await page.reload();
  assert.deepEqual((await recovery).postDataJSON(),{operation_ids:[operationId]});
  await page.locator('details[open] > summary').filter({hasText:'Manual import'}).waitFor();
  assert.deepEqual(errors,[]);
  console.log('Library navigation, conflict, retained recovery, failed edit and delayed reads passed.');
} finally {await browser.close();}
