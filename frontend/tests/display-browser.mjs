import assert from 'node:assert/strict';
import axe from 'axe-core';
import {launchChromium} from './playwright.mjs';

const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
assert.equal(new URL(JSON.parse(process.env.UI_FIXTURE_JSON).api).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage({timezoneId:'America/New_York',viewport:{width:390,height:844}});
  await page.addInitScript({content:axe.source});
  const errors=[];
  page.on('pageerror',err=>errors.push(err.message));
  page.setDefaultTimeout(12000);
  const seed=await page.request.post(origin+'/api/fixture/calendar-seed');
  assert.equal(seed.status(),200);
  // Keep the pilot in the displayed month even when the fixture runs on the last day.
  const day=(await seed.json()).dates.d1;
  await page.clock.setFixedTime(new Date(day+'T12:00:00Z'));
  await page.goto(origin+'/#/settings/ui');
  // Reasoning (#908): Theme and Interface language are now global app preferences (shared across TV and Movies),
  // while Header color and Movie runtime format are newly exposed.
  await page.getByRole('combobox',{name:'Interface language',exact:true}).selectOption('is');
  await page.getByRole('combobox',{name:'Theme',exact:true}).selectOption('dark');
  await page.getByRole('combobox',{name:'Header color',exact:true}).selectOption('blue');
  const tv=page.getByRole('group',{name:'TV series',exact:true});
  const films=page.getByRole('group',{name:'Movies',exact:true});
  await tv.getByText('Display and Calendar',{exact:true}).press('Enter');
  await tv.getByRole('combobox',{name:'Locale',exact:true}).selectOption('is-IS');
  await tv.getByRole('combobox',{name:'Time zone',exact:true}).selectOption('Atlantic/Reykjavik');
  await tv.getByRole('combobox',{name:'Time style',exact:true}).selectOption('twenty_four');
  await tv.getByRole('combobox',{name:'Date style',exact:true}).selectOption('short');
  for (const column of ['Quality profile','Size','Year']) await tv.getByRole('checkbox',{name:column,exact:true}).uncheck();
  await tv.getByLabel('First day of week').selectOption('1');
  await tv.getByLabel('Week column header').selectOption('long');
  await tv.getByLabel('Season premieres only').check();
  await tv.getByLabel('All-day TV feed (UTC)').check();
  await films.getByText('Display and Calendar',{exact:true}).click();
  assert.equal(await tv.getByLabel('Movie information language').count(),0);
  await films.getByLabel('Movie information language').selectOption('es');
  await films.getByLabel('Movie runtime format').selectOption('minutes');
  await films.getByLabel('Show relative dates').check();
  await films.getByRole('combobox',{name:'Locale',exact:true}).selectOption('en-GB');
  // Reasoning (#908): Both "Visible library columns" and "Calendar defaults" contain an "In cinemas" checkbox;
  // scope explicitly to "Calendar defaults" when toggling calendar release types.
  await films.getByRole('group',{name:'Calendar defaults',exact:true}).getByRole('checkbox',{name:'In cinemas',exact:true}).uncheck();
  await films.getByLabel('Include unmonitored').check();
  await page.getByRole('button',{name:'Save UI settings'}).click();
  await page.getByText('Safnstillingar vistaðar.').waitFor();
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  const saved=await (await page.request.get(origin+'/api/v1/config/ui')).json();
  assert.deepEqual(saved.library.tv.display.columns,['files','monitoring']);
  assert.equal(saved.library.theme,'dark');
  assert.equal(saved.library.language,'is');
  assert.equal(saved.library.header_color,'blue');
  assert.equal(saved.library.movies.display.language,'is');
  assert.equal(saved.library.movies.display.movie_info_language,'es');
  assert.equal(saved.library.movies.display.movie_runtime_format,'minutes');
  assert.equal(saved.library.movies.display.show_relative_dates,true);
  assert.deepEqual(saved.library.movies.display.release_types,['digital','physical']);
  await page.goto(origin+'/#/calendar');
  await page.reload();
  const cal=page.getByRole('region',{name:'Dagatal',exact:true});
  await cal.getByRole('checkbox',{name:'Aðeins fyrstu þættir hverrar þáttaraðar',checked:true}).waitFor();
  assert.equal(await page.locator('html').getAttribute('data-theme'),'dark');
  await page.getByRole('navigation',{name:'Vinnusvæði'}).waitFor();
  const query = async name => new URL(await cal.getByLabel(name+' – straumtengill',{exact:true}).inputValue()).searchParams;
  assert.equal((await query('Sjónvarp')).get('all_day'),'true');
  assert.equal((await query('Sjónvarp')).has('unmonitored'),false);
  assert.equal((await query('Kvikmyndir')).get('unmonitored'),'true');
  assert.equal((await query('Kvikmyndir')).get('release_types'),'digital,physical');
  await cal.locator('li.entry.tv').filter({hasText:'Calendar pilot'}).getByText('02:30',{exact:true}).waitFor();
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  await page.setViewportSize({width:1440,height:900});
  await cal.getByRole('button',{name:'Vika',exact:true}).click();
  assert.equal(await cal.getByRole('columnheader').first().innerText(),
    await page.evaluate(()=>new Intl.DateTimeFormat('is-IS',{weekday:'long',timeZone:'UTC'}).format(new Date('2026-01-05'))));
  await cal.getByRole('button',{name:'Mánuður',exact:true}).click();
  // Chromium and Node can have different ICU versions and short-date conventions.
  const dayLabel=await page.evaluate(day=>new Intl.DateTimeFormat('is-IS',
    {dateStyle:'short',timeZone:'UTC',calendar:'gregory'}).format(new Date(day)),day);
  await cal.locator('button[data-date="'+day+'"]').press('Enter');
  assert.equal(await cal.locator('#calendar-day-heading').innerText(),dayLabel);
  const detail=cal.getByRole('region',{name:dayLabel,exact:true});
  await detail.getByRole('list',{name:'Færslur fyrir '+dayLabel,exact:true}).getByText('Calendar pilot',{exact:false}).waitFor();
  // A light adjacent-month cell would hide the dark theme's light foreground.
  const outside=cal.locator('td.outside').first();
  // A four-week February starting on Sunday has no adjacent-month cells.
  if(!await outside.count())await cal.getByRole('button',{name:'Næsti mánuður'}).click();
  await outside.waitFor();
  assert.ok(await outside.evaluate(cell=>{
    const style=getComputedStyle(cell);
    return style.backgroundColor===getComputedStyle(document.body).backgroundColor && style.color!==style.backgroundColor;
  }));
  await page.goto(origin+'/#/tv/series');
  await page.getByRole('link',{name:'Dagatal',exact:true}).waitFor();
  const table=page.getByRole('table',{name:'Þáttaraðir',exact:true});
  await table.getByRole('columnheader',{name:'Skrár'}).waitFor();
  assert.equal(await table.getByRole('columnheader',{name:/Snið/}).count(),0);
  await page.goto(origin+'/#/movies');
  await page.getByRole('table',{name:'Kvikmyndir',exact:true}).getByRole('columnheader',{name:'Snið og stærð'}).waitFor();
  // Reasoning (#908): Theme, header color, and interface language remain global when switching TV -> Movies.
  assert.equal(await page.locator('html').getAttribute('data-theme'),'dark');
  assert.equal(await page.locator('header.masthead').getAttribute('data-header-color'),'blue');
  await page.getByRole('link',{name:'Dagatal',exact:true}).waitFor();
  // Global appearance remains in effect until a scoped language is explicitly edited.
  await page.goto(origin+'/#/settings/ui');
  const globalFields=page.locator('fieldset').filter({has: page.locator('option[value="blue"]')}).last();
  await globalFields.locator('select').filter({has:page.locator('option[value="light"]')}).selectOption('light');
  await globalFields.locator('select').filter({has:page.locator('option[value="pt-br"]')}).selectOption('en');
  await page.locator('button.primary:visible').last().click();
  await page.getByText('Library preferences saved.').waitFor();
  // Verify all supported locales remain available per library.
  const tvGroup=page.getByRole('group',{name:'TV series',exact:true});
  const moviesGroup=page.getByRole('group',{name:'Movies',exact:true});
  for (const group of [tvGroup,moviesGroup]) {
    if (!await group.locator('details').evaluate(el=>el.open)) {
      await group.getByText('Display and Calendar',{exact:true}).click();
    }
  }
  const tvLangOptions=await tvGroup.getByRole('combobox',{name:/^Interface language/}).locator('option').evaluateAll(opts=>opts.map(o=>o.value));
  assert.deepEqual(tvLangOptions,['en','is','da','nb','sv','fi','de','es','fr','it','nl','pl','pt-br','ja','ko','zh-cn']);
  await tvGroup.getByRole('combobox',{name:/^Interface language/}).selectOption('de');
  await moviesGroup.getByRole('combobox',{name:/^Interface language/}).selectOption('pt-br');
  await page.getByRole('button',{name:'Save UI settings'}).click();
  await page.getByText('Preferências da biblioteca salvas.').waitFor();
  assert.equal(await page.locator('html').getAttribute('lang'),'pt-br');
  await page.getByRole('navigation',{name:'Área de trabalho'}).waitFor();
  // Run axe-core WCAG 2.2 AA audit on main in light theme (Movies = pt-br) and dark theme (TV = de).
  const lightAxe=await page.evaluate(async()=>window.axe.run(document.querySelector('main')||document.body,{runOnly:{type:'tag',values:['wcag2a','wcag2aa','wcag21a','wcag21aa','wcag22aa']}}));
  assert.deepEqual(lightAxe.violations,[],`light axe violations: ${JSON.stringify(lightAxe.violations)}`);
  await page.goto(origin+'/#/tv/series');
  assert.equal(await page.locator('html').getAttribute('lang'),'de');
  await page.getByRole('navigation',{name:'Arbeitsbereich'}).waitFor();
  await page.getByRole('link',{name:'Kalender',exact:true}).waitFor();
  await page.goto(origin+'/#/settings/ui');
  // The theme is global, so switch the audit surface to dark explicitly.
  await page.evaluate(()=>document.documentElement.dataset.theme='dark');
  const darkAxe=await page.evaluate(async()=>window.axe.run(document.querySelector('main')||document.body,{runOnly:{type:'tag',values:['wcag2a','wcag2aa','wcag21a','wcag21aa','wcag22aa']}}));
  assert.deepEqual(darkAxe.violations,[],`dark axe violations: ${JSON.stringify(darkAxe.violations)}`);
  // Untranslated secondary panel copy falls back to exact English in German mode.
  await page.goto(origin+'/#/settings/tags');
  await page.getByRole('heading',{name:'Tags'}).waitFor();
  await page.getByText('Labels use lowercase letters, digits and hyphens. Creating an existing label returns that tag. TV and movie tags are separate.',{exact:true}).waitFor();
  await page.getByRole('button',{name:'Reload tags',exact:true}).waitFor();
  await page.getByRole('navigation',{name:'Arbeitsbereich'}).waitFor();
  assert.deepEqual(errors,[]);
  console.log('Scoped display, 16 interface languages, English fallback, axe-core AA, theme, columns, locale, time-zone and calendar choices survived reload.');
} finally { await browser.close(); }
