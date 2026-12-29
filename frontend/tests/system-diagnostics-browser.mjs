import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {launchChromium} from './playwright.mjs';

// Router and request behavior with synthetic HTTP replies. A separate
// system_diagnostics Rust test verifies mounted projections and storage.
const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage();
  page.setDefaultTimeout(5000);
  const errors=[],clears=[],queries=[];
  page.on('pageerror',error=>errors.push(error.message));
  const defaults={layout:'table',sort:'title',descending:false,limit:25,filters:[]};
  let stale=true, failDownload=true;
  const empty=new Set();
  await page.route('**/api/**',async route=>{
    const request=route.request(),url=new URL(request.url());
    if(url.pathname==='/api/v1/config/ui')return route.fulfill({json:{revision:1,library:{default_domain:'tv',tv:defaults,movies:defaults}}});
    const stream=url.pathname.replace('/api/v1/system/','');
    if(request.method()==='DELETE'){
      clears.push([stream,request.postDataJSON()]);
      if(stale)return route.fulfill({status:409,json:{error:{message:'New records arrived.'}}});
      empty.add(stream);
      return route.fulfill({status:204,body:''});
    }
    if(stream==='events'){
      const query=Object.fromEntries(url.searchParams);
      queries.push(query);
      const matches=!query.search||'import list sync failed'.includes(query.search.toLowerCase());
      const items=empty.has(stream)||!matches?[]:[{id:5,recorded_at:1800000000,scope:'movies',source:'list',level:'error',message:'Import list sync failed',subject:'Weekend films',library_id:null,command_id:'00000000-0000-0000-0000-000000000005',error_code:'provider_unavailable'}];
      return route.fulfill({json:{items,offset:Number(query.offset),limit:50,through:!empty.has(stream)&&!query.search&&!query.level&&!query.scope?5:0,total:items.length?51:0}});
    }
    if(stream==='updates/check')return route.fulfill({json:{
      channel:null,target:'x86_64-unknown-linux-gnu',unsupported:'No local release source configured.',checking:false,history:[],installations:[],install_unavailable:'Supervisor unavailable.'
    }});
    if(stream==='updates')return route.fulfill({json:{version:'0.1.0',operator_managed:true,installable:false,observations:[{version:'0.1.0',observed_at:1800000000}]}});
    for(const name of ['application','update']){
      if(stream==='logs/'+name){
        const count=empty.has(stream)?0:2;
        return route.fulfill({json:{filename:name+'.txt',last_write:1800000000,records:count,through:count}});
      }
      if(stream==='logs/'+name+'/'+name+'.txt'){
        if(url.searchParams.get('download')==='true'){
          if(failDownload){failDownload=false;return route.fulfill({status:503,body:''});}
          return route.fulfill({contentType:'text/plain; charset=utf-8',body:'downloaded export '+name});
        }
        return route.fulfill({contentType:'text/plain; charset=utf-8',body:'safe export '+name});
      }
    }
    return route.fulfill({status:404,json:{}});
  });
  const button=name=>page.getByRole('button',{name,exact:true});
  await page.goto(origin+'/#/system/events');
  await page.getByText(/Import list sync failed/).click();
  await page.getByText(/Event #5/).waitFor();
  await page.getByText('Import list sync failed · Weekend films').waitFor();
  await page.getByText(/Reason: The service could not be reached/).waitFor();
  await page.getByRole('link',{name:'Open Import lists'}).waitFor();
  await button('Next events').click();
  await button('Previous events').waitFor();
  assert.equal(queries.at(-1).offset,'50');
  const search=page.getByRole('searchbox',{name:'Search events'});
  await search.fill('  LIST sync  ');
  await search.press('Enter');
  await page.getByText('51 events matching your search').waitFor();
  assert.equal(queries.at(-1).offset,'0');
  assert.equal(queries.at(-1).search,'LIST sync');
  assert.equal(await button('Clear all events').count(),0);
  await button('Next events').click();
  await page.getByText('51 events matching your search').waitFor();
  assert.equal(queries.at(-1).search,'LIST sync');
  assert.equal(queries.at(-1).offset,'50');
  await search.fill('%_&');
  await button('Find events').click();
  await page.getByText('No matching events.').waitFor();
  assert.equal(queries.at(-1).search,'%_&');
  assert.equal(await button('Clear all events').count(),0);
  await button('Reset search').click();
  await button('Clear all events').waitFor();
  assert.equal(queries.at(-1).search,undefined);
  await page.getByRole('combobox',{name:'Level'}).selectOption('error');
  await page.getByText(/Import list sync failed/).waitFor();
  assert.equal(queries.at(-1).level,'error');
  assert.equal(queries.at(-1).offset,'0');
  assert.equal(await button('Clear all events').count(),0);
  await page.getByRole('combobox',{name:'Level'}).selectOption('');
  page.once('dialog',d=>d.dismiss());
  await button('Clear all events').click();
  assert.equal(clears.length,0);
  page.once('dialog',d=>d.accept());
  await button('Clear all events').click();
  await page.getByText(/New records arrived/).waitFor();
  assert.equal(await button('Clear all events').count(),0);
  stale=false;
  await button('Refresh system events').click();
  page.once('dialog',d=>d.accept());
  await button('Clear all events').click();
  await page.getByText('No matching events.').waitFor();
  for(const name of ['application','update']){
    await page.goto(origin+'/#/system/logs/files'+(name==='update'?'/update':''));
    await button('Read log').click();
    await page.getByText('safe export '+name).waitFor();
    // Reasoning: all downloads now use the authenticated file helper. Verify
    // the resulting bytes and filename as well as the failure and retry path.
    if(name==='application'){
      await button('Download log').click();
      await page.getByText(/Log download failed/).waitFor();
    }
    const [download]=await Promise.all([page.waitForEvent('download'),button('Download log').click()]);
    assert.equal(download.suggestedFilename(),name+'.txt');
    assert.equal(await readFile(await download.path(),'utf8'),'downloaded export '+name);
    await page.getByText('Download started for '+name+'.txt.').waitFor();
    const before=clears.length;
    let confirmation='';
    page.once('dialog',async d=>{confirmation=d.message();await d.dismiss();});
    await button('Clear '+name+' log').click();
    assert.ok(confirmation.includes('the '+name+' log'));
    assert.equal(clears.length,before);
    page.once('dialog',d=>d.accept());
    await button('Clear '+name+' log').click();
    await page.getByText('No '+name+' log records.').waitFor();
  }
  // The update log links to the independent release-check view even after clearing.
  await page.getByRole('link',{name:'View recent release checks'}).click();
  await page.getByText('Running hrrdarr 0.1.0').waitFor();
  await page.getByText(/Updates are managed by the operator/).waitFor();
  await page.getByText(/No local release source configured/).waitFor();
  assert.equal(await button('Check for updates').count(),0);
  assert.equal(await page.getByRole('button',{name:/install|rollback/i}).count(),0);
  assert.deepEqual(clears,[['events',{through:5,confirm:true}],['events',{through:5,confirm:true}],
    ['logs/application',{through:2,confirm:true}],['logs/update',{through:2,confirm:true}]]);
  assert.deepEqual(errors,[]);
} finally {await browser.close();}
