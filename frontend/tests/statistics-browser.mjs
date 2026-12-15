import assert from 'node:assert/strict';
import {launchChromium} from './playwright.mjs';
import {navigate} from './workspace.mjs';
const origin = process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
assert.equal(new URL(JSON.parse(process.env.UI_FIXTURE_JSON).api).hostname,'127.0.0.1');
const browser = await launchChromium();
try {
  const page = await browser.newPage({viewport:{width:390,height:844},isMobile:true,deviceScaleFactor:2});
  page.setDefaultTimeout(10000);
  await page.goto(origin);
  await navigate(page,'Statistics');
  const tv = page.getByRole('region',{name:'TV series',exact:true});
  const movies = page.getByRole('region',{name:'Movies',exact:true});
  await tv.getByText('No titles yet.').waitFor();
  await movies.getByText('No titles yet.').waitFor();
  const seed = await page.request.post(origin+'/api/fixture/calendar-seed');
  assert.equal(seed.status(),200);
  const offline='**/api/v1/movies/statistics';
  await page.route(offline,r=>r.abort('internetdisconnected'));
  await page.reload();
  await movies.getByRole('alert').waitFor();
  await tv.locator('dl').getByText('4',{exact:true}).waitFor();
  await page.unroute(offline);
  await movies.getByRole('button',{name:'Retry statistics'}).click();
  await movies.locator('dl').getByText('2',{exact:true}).waitFor();
  for (const section of [tv,movies]) {
    for (const label of ['Quality profiles','Tags']) {
      await section.getByText(label,{exact:true}).press('Enter');
      await section.getByRole('table',{name:label}).getByRole('rowheader').first().waitFor();
    }
  }
  const filter=page.getByRole('searchbox',{name:'Filter titles',exact:true});
  await filter.fill('Harbor');await filter.press('Enter');
  await movies.getByText('No matching titles.').waitFor();
  await tv.locator('dl').getByText('3',{exact:true}).waitFor();
  assert.ok(await page.evaluate(()=>innerWidth===390&&document.documentElement.scrollWidth<=innerWidth));
  await page.setViewportSize({width:1440,height:900});
  await page.getByRole('button',{name:'Clear filter'}).click();
  await movies.locator('dl').getByText('2',{exact:true}).waitFor();
  assert.equal(new URL(page.url()).hash,'#/statistics');
  console.log('PASS filtered statistics, separate errors, scoped counts and phone reflow');
} finally { await browser.close(); }
