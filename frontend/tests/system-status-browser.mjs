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
  assert.equal(report.disks.length,1,'Both fixture roots share one device');
  assert.equal(report.disks[0].roots.length,2);
  await page.getByText(report.version,{exact:true}).waitFor();
  const storage=page.getByRole('region',{name:'Library storage'});
  await storage.getByText(fixture.tv_path,{exact:true}).waitFor();
  await storage.getByText(fixture.movie_path,{exact:true}).waitFor();
  assert.equal(await storage.getByRole('article').count(),1);
  await page.setViewportSize({width:390,height:844});

  await page.route(endpoint,route=>route.fulfill({status:503,json:{error:{code:'system_status_busy',message:'Busy'}}}),{times:1});
  assert.equal((await read()).status(),503);
  await page.getByRole('alert').filter({hasText:'may be stale'}).waitFor();
  assert.ok(await storage.getByText(fixture.tv_path,{exact:true}).isVisible());

  const unavailable={...report.disks[0].roots[0],id:999,path:'/missing/'+'x'.repeat(150)};
  const partial={...report,truncated:true,unavailable:[unavailable],
    disks:[{...report.disks[0],free_bytes:null,total_bytes:null}]};
  await page.route(endpoint,route=>route.fulfill({json:partial}),{times:1});
  await read();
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
