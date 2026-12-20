import assert from 'node:assert/strict';
import {launchChromium} from './playwright.mjs';
import {navigate} from './workspace.mjs';
const origin = process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const fixture = JSON.parse(process.env.UI_FIXTURE_JSON);
assert.equal(new URL(fixture.api).hostname,'127.0.0.1');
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
  const rootRow = async (section, name, expected) => {
    const table = section.getByRole('table',{name:'Root folders'});
    const row = table.getByRole('row').filter({has:page.getByRole('rowheader',{name,exact:true})});
    await row.waitFor();
    assert.deepEqual(await row.getByRole('cell').allTextContents(),expected);
  };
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
    for (const label of ['Quality profiles','Tags','Status','Root folders',...(section===tv?['Series types']:[])]) {
      await section.getByText(label,{exact:true}).press('Enter');
      await section.getByRole('table',{name:label}).getByRole('rowheader').first().waitFor();
    }
  }
  // The calendar seed has one TV file of unknown size and no movie files.
  await rootRow(tv,'No matching root',['2','1','Unknown']);
  await rootRow(movies,'No matching root',['2','0','0 B']);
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
  // Register both fixture directories through the live API. The calendar
  // titles stay outside those roots and must retain their original totals.
  const domains = [
    [tv,'tv','tv/series',fixture.tv_path,{tvdb_id:97701}],
    [movies,'movies','movies',fixture.movie_path,{tmdb_id:97701}],
  ];
  for (const [,domain,collection,path,identity] of domains) {
    const root = await page.request.post(`${origin}/api/v1/${domain}/root-folders`,{data:{path}});
    assert.equal(root.status(),201,await root.text());
    const title = await page.request.post(`${origin}/api/v1/${collection}`,{
      data:{...identity,title:'Root title',path:`${path}/Root title`},
    });
    assert.equal(title.status(),201,await title.text());
  }
  await page.reload();
  for (const [section,,,path] of domains) {
    await metric(section,'Titles',3);
    await section.getByText('Root folders',{exact:true}).press('Enter');
    await rootRow(section,path,['1','0','0 B']);
  }
  await rootRow(tv,'No matching root',['2','1','Unknown']);
  await rootRow(movies,'No matching root',['2','0','0 B']);
  for (const width of [1440,390]) {
    await page.setViewportSize({width,height:844});
    for (const [section,,,path] of domains) await rootRow(section,path,['1','0','0 B']);
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),`root overflow at ${width}px`);
  }
  console.log('PASS saved and title filters, separate errors, TV progress, scoped root totals and desktop/phone reflow');
} finally { await browser.close(); }
