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
  // Several progress counts may have the same value as the episode total.
  const metric=(section,name,value)=>section.locator('dl>div').filter({has:page.getByText(name,{exact:true})})
    .getByText(String(value),{exact:true}).waitFor();
  await tv.getByText('No titles yet.').waitFor();
  await movies.getByText('No titles yet.').waitFor();
  const seed = await page.request.post(origin+'/api/fixture/calendar-seed');
  assert.equal(seed.status(),200);
  const offline='**/api/v1/movies/statistics';
  await page.route(offline,r=>r.abort('internetdisconnected'));
  await page.reload();
  await movies.getByRole('alert').waitFor();
  await metric(tv,'Episodes',4);
  await metric(tv,'Monitored episodes',4);
  await metric(tv,'Downloaded episodes',1);
  await page.unroute(offline);
  await movies.getByRole('button',{name:'Retry statistics'}).click();
  await metric(movies,'Titles',2);
  for (const section of [tv,movies]) {
    for (const label of ['Quality profiles','Tags','Status',...(section===tv?['Series types']:[])]) {
      await section.getByText(label,{exact:true}).press('Enter');
      await section.getByRole('table',{name:label}).getByRole('rowheader').first().waitFor();
    }
  }
  await tv.getByText('Saved list filters',{exact:true}).click();
  await tv.getByRole('button',{name:'New list filter'}).click();
  await tv.getByLabel('Filter name').fill('Daily only');
  await tv.getByRole('combobox',{name:'Condition 1'}).selectOption('type_includes');
  await tv.getByRole('listbox',{name:/Values 1/}).selectOption('daily');
  await tv.getByRole('button',{name:'Save list filter'}).click();
  await tv.getByText('List filter saved.').waitFor();
  assert.equal(await tv.getByRole('combobox',{name:'List filter'}).locator('option:checked').innerText(),'Daily only (statistics)');
  await tv.getByRole('button',{name:'Apply list filter'}).click();
  await metric(tv,'Episodes',1);
  await metric(movies,'Titles',2);
  const filter=page.getByRole('searchbox',{name:'Filter titles',exact:true});
  await filter.fill('Harbor');await filter.press('Enter');
  await movies.getByText('No matching titles.').waitFor();
  await tv.getByText('No matching titles.').waitFor();
  await tv.getByRole('button',{name:'Clear saved filter'}).click();
  await metric(tv,'Episodes',3);
  assert.ok(await page.evaluate(()=>innerWidth===390&&document.documentElement.scrollWidth<=innerWidth));
  await page.setViewportSize({width:1440,height:900});
  await page.getByRole('button',{name:'Clear filter'}).click();
  await metric(movies,'Titles',2);
  assert.equal(new URL(page.url()).hash,'#/statistics');
  console.log('PASS saved and title filters, separate errors, TV progress, scoped breakdowns and phone reflow');
} finally { await browser.close(); }
