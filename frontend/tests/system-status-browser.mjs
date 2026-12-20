// Owned library_ui_fixture only. Real empty, shared filesystem and recovery
// reads with isolated HTTP overlays for failures and unavailable mounts.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';
import { workspaceLink } from './workspace.mjs';
const origin=process.env.UI_URL;
const fixture=JSON.parse(process.env.UI_FIXTURE_JSON);
for (const url of [origin,fixture.api]) assert.equal(new URL(url).hostname,'127.0.0.1');
const endpoint=origin+'/api/v1/system/status';
const browser=await launchChromium();
try {
  const page=await browser.newPage({viewport:{width:1280,height:900}});
  page.setDefaultTimeout(10000);
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  await page.goto(origin);
  await workspaceLink(page,'Status').press('Enter');
  await page.getByRole('heading',{name:'System status',exact:true}).waitFor();
  assert.equal(new URL(page.url()).hash,'#/system/status');
  await page.getByText('No library roots configured.').waitFor();
  const routes=page.getByRole('region',{name:'Runtime routes'});
  await routes.getByText(/Route inventory unavailable/).waitFor();

  for (const [domain,path] of [['tv',fixture.tv_path],['movies',fixture.movie_path]]) {
    const added=await page.request.post(origin+'/api/v1/'+domain+'/root-folders',{data:{path}});
    assert.equal(added.status(),201,await added.text());
  }
  const refresh=page.getByRole('button',{name:'Refresh status'});
  async function read() {
    const response=page.waitForResponse(endpoint);
    await refresh.press('Enter');
    return response;
  }
  const response=await read();
  assert.equal(response.status(),200);
  const report=await response.json();
  // The reduced library fixture has no authenticated operator or mounted clients.
  assert.equal(report.routes,null);
  assert.equal(report.disks.length,1,'Both fixture roots share one device');
  assert.equal(report.disks[0].roots.length,2);
  await page.getByText(report.version,{exact:true}).waitFor();
  const storage=page.getByRole('region',{name:'Library storage'});
  await storage.getByText(fixture.tv_path,{exact:true}).waitFor();
  await storage.getByText(fixture.movie_path,{exact:true}).waitFor();
  assert.equal(await storage.getByRole('article').count(),1);
  await page.setViewportSize({width:390,height:844});

  // Axum refuses overlapping methods at startup. Exercise the diagnostic
  // rendering separately from the real mounted graph in installed-session-browser.
  const repeated={method:'GET',path:'/sonarr/api/v3/system/status'};
  const items=Array.from({length:50},(_,i)=>({method:'GET',path:'/api/v1/system/fixture-'+i}));
  items.push(repeated,{method:'POST',path:'/api/v1/system/tasks/{key}/runs/{id}/cancel'});
  const inventory={items,duplicates:[{...repeated,count:2}]};
  await page.route(endpoint,route=>route.fulfill({json:{...report,routes:inventory}}),{times:1});
  await read();
  await routes.getByText(/registered 2 times/).waitFor();
  await routes.getByText('View routes (52)').press('Enter');
  await routes.getByText('Showing 50 of 52 matching routes.').waitFor();
  await routes.getByRole('button',{name:'Show more routes'}).press('Enter');
  await routes.getByText('Showing 52 of 52 matching routes.').waitFor();
  const search=routes.getByRole('searchbox',{name:'Filter by method or path'});
  await search.fill('post /API/v1/system/tasks');
  await routes.getByText('Showing 1 of 1 matching routes.').waitFor();
  const cancel=routes.getByText('POST /api/v1/system/tasks/{key}/runs/{id}/cancel',{exact:true});
  await cancel.waitFor();
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  await search.fill('missing');
  await routes.getByText('No routes match this filter.').waitFor();
  await search.fill('cancel');

  await page.route(endpoint,route=>route.fulfill({status:503,json:{error:{code:'system_status_busy',message:'Busy'}}}),{times:1});
  assert.equal((await read()).status(),503);
  await page.getByRole('alert').filter({hasText:'may be stale'}).waitFor();
  assert.ok(await storage.getByText(fixture.tv_path,{exact:true}).isVisible());
  assert.ok(await cancel.isVisible());

  const invalid={items:[{method:'GET',path:'/api/v1/system/status?query=private'}],duplicates:[]};
  await page.route(endpoint,route=>route.fulfill({json:{...report,routes:invalid}}),{times:1});
  await read();
  await page.getByRole('alert').filter({hasText:'Invalid system route inventory'}).waitFor();
  assert.equal(await routes.getByText(/query=private/).count(),0);

  const unavailable={...report.disks[0].roots[0],id:999,path:'/missing/'+'x'.repeat(150)};
  const partial={...report,truncated:true,unavailable:[unavailable],
    disks:[{...report.disks[0],free_bytes:null,total_bytes:null}]};
  await page.route(endpoint,route=>route.fulfill({json:partial}),{times:1});
  await read();
  await routes.getByText(/Route inventory unavailable/).waitFor();
  assert.equal(await routes.getByText(/registered 2 times/).count(),0);
  await storage.getByText(unavailable.path,{exact:true}).waitFor();
  await storage.getByText(/Available space unknown/).waitFor();
  await storage.getByRole('alert').filter({hasText:'256'}).waitFor();
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));

  await page.route(endpoint,route=>route.fulfill({json:{}}),{times:1});
  await page.reload();
  await page.getByRole('alert').filter({hasText:'Invalid system status response'}).waitFor();
  assert.equal(await storage.count(),0);
  assert.equal((await read()).status(),200);
  await storage.getByText(fixture.movie_path,{exact:true}).waitFor();
  assert.equal(await page.getByRole('alert').count(),0);
  assert.deepEqual(errors,[]);
} finally {await browser.close();}
