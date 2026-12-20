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
  const checkRow = async (table, name, expected) => {
    const header = table.getByRole('rowheader',{name,exact:true});
    await header.waitFor();
    assert.deepEqual(await header.locator('..').getByRole('cell').allTextContents(),expected);
  };
  const rootRow = (section,name,expected) => checkRow(section.getByRole('table',{name:'Root folders'}),name,expected);
  const disclosure = tv.getByText('Series, seasons and episodes',{exact:true});
  const series = tv.getByRole('table',{name:'Series statistics',exact:true});
  const harbor = series.getByRole('button',{name:'Calendar Harbor',exact:true});
  const daily = series.getByRole('button',{name:'Calendar Daily',exact:true});
  const seasons = tv.getByRole('table',{name:'Seasons for Calendar Harbor'});
  const episodes = tv.getByRole('table',{name:'Episodes for Calendar Harbor'});
  const checkHarbor = async () => {
    await checkRow(series,/^Calendar Harbor\b/,['1 of 27','1','Unknown']);
    await checkRow(seasons,/^Specials\b/,['0 of 1','0','0 B']);
    await checkRow(seasons,/^Season 1\b/,['1 of 3','1','Unknown']);
    await checkRow(seasons,/^Season 2\b/,['0 of 23','0','0 B']);
    await checkRow(episodes,'S00E01 Harbor special',['No','No']);
    await checkRow(episodes,'S01E02 Calendar second',['Yes','Yes']);
  };
  await tv.getByText('No titles yet.').waitFor();
  await movies.getByText('No titles yet.').waitFor();
  // The season editor fixture adds a special and 23 unmonitored followups
  // to Calendar Harbor, so the 25-episode page has a real second page.
  const seed = await page.request.post(origin+'/api/fixture/season-editor-seed');
  assert.equal(seed.status(),200);
  const offline='**/api/v1/movies/statistics';
  await page.route(offline,r=>r.abort('internetdisconnected'));
  await page.reload();
  await movies.getByRole('alert').waitFor();
  await metric(tv,'Episodes',28);
  await metric(tv,'Monitored episodes',4);
  await metric(tv,'Downloaded episodes',1);
  await disclosure.press('Enter');
  await harbor.press('Enter');
  await checkHarbor();
  assert.equal(await movies.getByText('Series, seasons and episodes',{exact:true}).count(),0);
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  await tv.getByRole('button',{name:'Next episodes',exact:true}).click();
  await checkRow(episodes,'S02E23 Harbor followup 23',['No','No']);
  await page.unroute(offline);
  await movies.getByRole('button',{name:'Retry statistics'}).click();
  await metric(movies,'Titles',2);
  // Retrying movies keeps the TV selection and episode offset.
  await checkRow(episodes,'S02E23 Harbor followup 23',['No','No']);
  await tv.getByRole('button',{name:'Previous episodes',exact:true}).press('Enter');
  await checkHarbor();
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
  assert.equal(await disclosure.evaluate(summary=>summary.parentElement.open),false);
  await disclosure.press('Enter');
  await daily.click();
  await checkRow(tv.getByRole('table',{name:'Episodes for Calendar Daily'}),'S2026E01 Calendar hidden',['Yes','No']);
  assert.equal(await harbor.count(),0,'statistics-only filters scope the series page');
  const filter=page.getByRole('searchbox',{name:'Filter titles',exact:true});
  await filter.fill('Harbor');await filter.press('Enter');
  await movies.getByText('No matching titles.').waitFor();
  await tv.getByText('No matching titles.').waitFor();
  await tv.getByRole('button',{name:'Clear saved filter'}).click();
  // Harbor owns the additional 24 episode rows, while the daily title is filtered out.
  await metric(tv,'Episodes',27);
  assert.equal(await disclosure.evaluate(summary=>summary.parentElement.open),false);
  await disclosure.click();
  await harbor.waitFor();
  assert.equal(await daily.count(),0,'title filter scopes the series page');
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
  await disclosure.click();
  await page.route('**/api/v1/episodes?*',route=>route.abort('internetdisconnected'),{times:1});
  await harbor.click();
  await tv.getByRole('button',{name:'Retry episodes'}).click();
  await checkHarbor();
  await series.getByRole('button',{name:'Root title',exact:true}).click();
  await tv.getByText('No seasons recorded.').waitFor();
  await tv.getByText('No episodes on this page.').waitFor();
  assert.equal(await episodes.count(),0,'selecting another series clears old episodes');
  await harbor.click();
  await checkHarbor();
  for (const width of [1440,390]) {
    await page.setViewportSize({width,height:844});
    for (const [section,,,path] of domains) await rootRow(section,path,['1','0','0 B']);
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),`root overflow at ${width}px`);
  }
  // Fill the ten-series page and verify that moving between pages resets the selection.
  for (let i=1;i<=8;i++) {
    const added = await page.request.post(origin+'/api/v1/tv/series',{
      data:{tvdb_id:97701+i,title:`Zed ${i}`,path:`${fixture.tv_path}/Zed ${i}`},
    });
    assert.equal(added.status(),201,await added.text());
  }
  await page.reload();
  await metric(tv,'Titles',11);
  await disclosure.press('Enter');
  await harbor.click();
  await checkHarbor();
  await tv.getByRole('button',{name:'Next series',exact:true}).press('Enter');
  await series.getByRole('button',{name:'Zed 8',exact:true}).waitFor();
  assert.equal(await episodes.count(),0);
  await tv.getByRole('button',{name:'Previous series',exact:true}).click();
  assert.equal(await harbor.getAttribute('aria-expanded'),'false');
  console.log('PASS saved filters, series and episode paging, season coverage, retries, scoped roots and desktop/phone reflow');
} finally { await browser.close(); }
