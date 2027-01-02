// Run against a fresh library_ui_fixture and Vite. The qBittorrent double is read-only.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { launchChromium } from './playwright.mjs';
import { navigate } from './workspace.mjs';

const origin=process.env.UI_URL;
const fixture=JSON.parse(process.env.UI_FIXTURE_JSON);
for(const url of [origin,fixture.api])assert.equal(new URL(url).hostname,'127.0.0.1');
const token='browser-qbit-write-only-849';
let rejectTest=false;
const unexpected=[],reads=[];
const server=createServer((request,response)=>{
  const url=new URL(request.url,'http://127.0.0.1');
  const send=(status,body)=>{
    response.writeHead(status,{'content-type':typeof body==='string'?'text/plain':'application/json'});
    response.end(typeof body==='string'?body:JSON.stringify(body));
  };
  const replies={
    '/api/v2/app/webapiVersion':'2.10.0','/api/v2/app/version':'v4.6.0',
    '/api/v2/app/preferences':{queueing_enabled:true,save_path:'/remote',dht:true,max_ratio_enabled:false,max_ratio:-1,max_ratio_act:0,max_seeding_time_enabled:false,max_seeding_time:-1,max_inactive_seeding_time_enabled:false,max_inactive_seeding_time:-1},
    '/api/v2/torrents/categories':{shows:{savePath:'/remote/shows'},films:{savePath:'/remote/films'}},
    '/api/v2/torrents/info':[],
  };
  if(request.method!=='GET'||!Object.hasOwn(replies,url.pathname)){
    unexpected.push([request.method,url.pathname]);return send(404,'Unsupported');
  }
  if(rejectTest||request.headers.authorization!==`Bearer ${token}`)return send(403,'Authentication required');
  if(url.pathname==='/api/v2/torrents/info')reads.push(url.searchParams.get('category'));
  send(200,replies[url.pathname]);
});
await new Promise((resolve,reject)=>{server.once('error',reject);server.listen(0,'127.0.0.1',resolve);});
const endpoint=`http://127.0.0.1:${server.address().port}`;
const browser=await launchChromium();
try {
  const page=await browser.newPage({viewport:{width:1280,height:900}});
  page.setDefaultTimeout(20000);
  const errors=[];page.on('pageerror',error=>errors.push(error.message));
  const editor=page.getByRole('article',{name:'Provider editor'});
  const field=label=>editor.getByLabel(label,{exact:true});
  const select=label=>editor.getByLabel(new RegExp(`^${label}`));
  const button=label=>editor.getByRole('button',{name:label,exact:true});
  const get=async path=>{
    const reply=await page.request.get(origin+path);assert.equal(reply.status(),200);
    const text=await reply.text();assert.ok(!text.includes(token),'An API response exposed a credential');return JSON.parse(text);
  };
  async function submit(control,method,path,status=200,retries=5){
    const done=page.waitForResponse(r=>r.request().method()===method&&new URL(r.url()).pathname===path);
    await control.click();const reply=await done;
    const text=await reply.text();assert.ok(!text.includes(token),'A provider response exposed a credential');
    // A simultaneous scheduled refresh owns the provider lane. Only a rejected
    // read-only probe is safe to repeat, never a save or a bulk operation.
    if(reply.status()===429 && path.endsWith('/test') && JSON.parse(text).error.code==='provider_busy' && retries>0){
      await page.waitForTimeout(500);
      return submit(control,method,path,status,retries-1);
    }
    assert.equal(reply.status(),status,text);return text?JSON.parse(text):null;
  }
  const path='/api/v1/providers';
  await page.goto(origin);await navigate(page,'Providers');
  const before=(await get(path)).total;
  for(const domain of ['tv','movies']){
    const reply=await page.request.post(`${origin}/api/v1/${domain}/tags`,{data:{label:`qbit-${domain}`}});
    assert.ok(reply.ok(),await reply.text());
  }
  await page.getByRole('button',{name:'New provider',exact:true}).click();
  await select('Provider type').selectOption('qbittorrent');
  await field('Name').fill('Shared qBit');await field('Endpoint').fill(endpoint);
  await field('Movie scope').check();
  await field('TV download category').fill('shows');await field('Movie download category').fill('films');
  await field('TV imported category').fill('done/shows');await field('Movie imported category').fill('done');
  await select('TV initial state').selectOption('forced');await select('Movie initial state').selectOption('stopped');
  await select('TV content layout').selectOption('original');await select('Movie content layout').selectOption('subfolder');
  await select('TV recent priority').selectOption('1');await select('Movie older priority').selectOption('1');
  await field('TV add series tags').check();await field('TV use inactive seeding time').check();
  assert.equal(await editor.getByLabel(/^Movie (add series tags|use inactive seeding time)/).count(),0);
  await field('TV download sequentially').check();await field('Movie prioritize first and last pieces').check();
  await select('Credential action').selectOption('replace');await select('Credential type').selectOption('api_key');await field('API key').fill(token);
  await button('Test draft').click();await page.getByRole('alert').filter({hasText:/categories must not overlap/i}).waitFor();
  assert.deepEqual(reads,[]);
  await field('Movie imported category').fill('done/films');
  const draft=await submit(button('Test draft'),'POST',`${path}/test-draft`);
  assert.deepEqual(draft.result.domains,['tv','movies']);assert.deepEqual(draft.result.missing_categories,['done/shows','done/films']);
  assert.deepEqual(reads,['shows','films']);assert.equal((await get(path)).total,before);
  const disabled=await submit(button('Save disabled'),'POST',path,201);
  assert.equal(disabled.enabled,false);assert.equal(disabled.has_credentials,true);
  const itemPath=`${path}/${disabled.id}`;
  const saved=await get(itemPath);
  assert.deepEqual(saved.settings.tv,{category:'shows',imported_category:'done/shows',recent_priority:1,older_priority:0,initial_state:'forced',content_layout:'original',sequential_order:true,first_last_first:false,add_tags:true,use_inactive_seeding_time:true,tags:[]});
  assert.deepEqual(saved.settings.movies,{category:'films',imported_category:'done/films',recent_priority:0,older_priority:1,initial_state:'stopped',content_layout:'subfolder',sequential_order:false,first_last_first:true,add_tags:false,tags:[]});
  await page.getByText('Provider saved. Test it to check the saved connection.',{exact:true}).waitFor();
  await page.reload();await navigate(page,'Providers');
  await page.getByRole('complementary',{name:'Saved providers'}).getByRole('button',{name:/^Shared qBit /}).click();
  await editor.getByRole('heading',{name:'Shared qBit',exact:true}).waitFor();
  assert.equal(await field('API key').count(),0);assert.equal(await field('TV use inactive seeding time').isChecked(),true);
  assert.equal(await select('Movie content layout').inputValue(),'subfolder');
  assert.equal(await field('Movie imported category').inputValue(),'done/films');
  assert.equal(await field('Movie prioritize first and last pieces').isChecked(),true);
  assert.equal(await select('TV initial state').inputValue(),'forced');
  rejectTest=true;
  await submit(button('Test saved provider'),'POST',`${itemPath}/test`,502);
  await editor.getByText(/Saved test: failure/).waitFor();
  rejectTest=false;
  const failed=await get(itemPath);
  const enabled=await submit(button('Save and enable'),'PUT',itemPath);
  assert.equal(enabled.test_status,'failure');
  assert.deepEqual(enabled.last_test,{...failed.last_test,revision:enabled.revision});
  await page.getByText(/these settings failed their last test/).waitFor();
  await field('Movie imported category').fill('');
  const changed=await submit(button('Save and enable'),'PUT',itemPath);
  assert.equal(changed.test_status,'never_tested','Changing the imported category invalidates the test');
  assert.deepEqual(changed.settings.tv,saved.settings.tv);
  assert.deepEqual(changed.settings.movies,{...saved.settings.movies,imported_category:null});assert.equal(changed.has_credentials,true);
  const probe=await submit(button('Test saved provider'),'POST',`${itemPath}/test`);
  assert.equal(probe.revision,changed.revision);assert.deepEqual(probe.result.missing_categories,['done/shows']);
  await page.getByText('Saved connection test completed.',{exact:true}).waitFor();
  await page.getByText('Download client actions',{exact:true}).click();
  const batch=page.getByRole('region',{name:'Download client actions'});
  const choose=batch.getByLabel(/^Select Shared qBit/);
  const operation=batch.getByLabel(/^Bulk action/);
  const apply=batch.getByRole('button',{name:'Apply to selected clients',exact:true});
  await batch.getByLabel(/^Client library/).selectOption('movies');
  // A scheduled refresh can own the provider lane during this read-only batch.
  for(let attempt=0;;attempt++){
    const tests=await submit(batch.getByRole('button',{name:'Test all enabled clients'}),'POST',`${path}/testall`);
    const outcome=tests.items.find(item=>item.provider_id===changed.id)?.outcome;
    if(outcome?.code!=='provider_busy'||attempt===5){
      assert.equal(outcome?.status,'success',outcome?.code);
      break;
    }
    await page.waitForTimeout(500);
  }
  await batch.getByText(/Shared qBit.*success/i).waitFor();
  await operation.selectOption('disable');assert.equal(await choose.isDisabled(),true,'Bulk disabling a shared client affects both libraries');
  await operation.selectOption('delete');assert.equal(await choose.isDisabled(),true);
  await operation.selectOption('add');await choose.check();
  const tags=batch.getByLabel(/^Eligibility tags/);
  await tags.selectOption({label:'qbit-movies'});assert.equal(await tags.getByRole('option',{name:'qbit-tv'}).count(),0);
  const dropped=`${path}/bulk`;
  let committed=false;
  await page.route(`**${dropped}`,async route=>{
    const reply=await route.fetch();committed=reply.status()===200;await route.abort('failed');
  },{times:1});
  await apply.click();
  await batch.getByRole('alert').filter({hasText:/outcome unknown/i}).waitFor();assert.ok(committed);
  assert.equal(await apply.isDisabled(),true);
  await batch.getByRole('button',{name:'Check saved clients'}).click();
  await batch.getByRole('status').filter({hasText:/checked/i}).waitFor();
  const observed=await get(itemPath);
  const movieTag=(await get('/api/v1/movies/tags')).find(tag=>tag.label==='qbit-movies');
  assert.equal(observed.revision,changed.revision+1,'Lost responses must not replay a write');
  assert.deepEqual(observed.settings.tv,changed.settings.tv);assert.deepEqual(observed.settings.movies,{...changed.settings.movies,tags:[movieTag.id]});
  assert.equal(observed.enabled,true);assert.equal(observed.has_credentials,true);
  await page.setViewportSize({width:390,height:844});
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true,'Client settings overflow a narrow screen');
  assert.deepEqual(unexpected,[]);assert.deepEqual(errors,[]);
  console.log('PASS qBittorrent settings, draft and saved tests, TV-only options, scoped bulk update, lost acknowledgement and test all on owned loopback fixtures.');
}finally{
  try{await browser.close();}finally{server.closeAllConnections();await new Promise(done=>server.close(done));}
}
