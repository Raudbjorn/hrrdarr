import { answerConfirm } from './playwright.mjs';
import assert from 'node:assert/strict';
import {launchChromium, REQUEST_SETTLE_MS} from './playwright.mjs';

// Isolated settings UI fixture. Worker and lookup integration live in metadata_commands.rs.
const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage();
  page.setDefaultTimeout(5000);
  const defaults={layout:'table',sort:'title',descending:false,limit:25,filters:[]};
  const errors=[],writes=[],previews=[];
  let release;
  const delayed=new Promise(resolve=>{ release=resolve; });
  page.on('pageerror',error=>errors.push(error.message));
  const languages=[{code:'en',name:'English'},{code:'is',name:'Icelandic'},{code:'fr',name:'French'}];
  const path='/api/v1/tv/metadata-source';
  let revision=1, fallback='en', override=null;
  await page.route('**/api/**',async route=>{
    const request=route.request(),url=new URL(request.url());
    if(url.pathname==='/api/v1/config/ui')
      return route.fulfill({json:{revision:1,library:{default_domain:'tv',tv:defaults,movies:defaults}}});
    if(url.pathname==='/api/v1/tv/series')
      return route.fulfill({json:{items:[{id:9,title:'Show',year:2020,settings:{profile_name:null},statistics:{size_on_disk:null,file_count:0},tags:[],media_type:'tv'}],total:1,limit:25,offset:0}});
    if(url.pathname===path+'/9/folder'){
      const {language,revision:expected}=Object.fromEntries(url.searchParams);
      previews.push([request.method(),language,expected]);
      const data={series_id:9,revision,naming_revision:1,language:language==='inherit'?fallback:language};
      if(previews.length===1){
        await delayed;
        return route.fulfill({headers:{'x-delayed':'yes'},json:{...data,title:'Stale title',folder:'Stale folder'}});
      }
      if(previews.length===2)return route.fulfill({status:502,json:{error:{message:'Translation unavailable.'}}});
      if(data.language==='is')return route.fulfill({json:{...data,title:'Höfn',folder:null}});
      return route.fulfill({json:{...data,title:'Le port',folder:'TV - Le port'}});
    }
    if(![path,path+'/9'].includes(url.pathname))return route.fulfill({status:404,json:{}});
    const series_id=url.pathname===path?null:9;
    if(request.method()==='PUT'){
      const input=request.postDataJSON();
      writes.push([series_id,input]);
      if(input.revision!==revision)return route.fulfill({status:409,json:{error:{message:'Settings changed.'}}});
      if(series_id)override=input.language==='inherit'?null:input.language;
      else fallback=input.language;
      revision++;
    }
    const override_language=series_id?override:null;
    return route.fulfill({json:{source:'SkyHook (TVDB)',series_id,languages,revision,default_language:fallback,
      override_language,effective_language:override_language??fallback}});
  });
  // Enter via a link so a new screen must take focus from the previous one.
  await page.goto(origin+'/#/settings');
  await page.getByRole('navigation',{name:'Workspace'}).getByRole('link',{name:'TV metadata source',exact:true}).press('Enter');
  const title=page.getByRole('heading',{level:1,name:'TV metadata source',exact:true});
  await title.waitFor();
  assert.equal(await title.evaluate(node=>node===document.activeElement),true);
  assert.equal(await page.locator('main h1:visible').count(),1);
  const panel=page.getByRole('region',{name:'TV metadata source'});
  const button=name=>panel.getByRole('button',{name,exact:true});
  const language=panel.getByRole('combobox',{name:'Metadata language'});
  async function save(code){
    await language.selectOption(code);
    await button('Save language').click();
  }
  // A stored preference does not promise a translation.
  await panel.getByText(/SkyHook may offer English only/).waitFor();
  await save('is');
  await panel.getByText(/Preferred language: Icelandic/).waitFor();
  const scope=panel.getByRole('combobox',{name:'Apply to'});
  await scope.selectOption({label:'Show 2020 (#9)'});
  await panel.getByRole('option',{name:'Use TV default (is)'}).waitFor({state:'attached'});
  const preview=button('Preview series folder');
  await language.selectOption('fr');
  const first=page.waitForRequest(r=>new URL(r.url()).pathname===path+'/9/folder');
  await preview.press('Enter');
  await first;
  await language.selectOption('en');
  await language.selectOption('fr');
  await preview.click();
  await panel.getByRole('alert').filter({hasText:'Translation unavailable.'}).waitFor();
  await preview.click();
  const current=panel.getByText('TV - Le port',{exact:true});
  await current.waitFor();
  const old=page.waitForResponse(r=>r.headers()['x-delayed']==='yes');
  release();
  await (await old).finished();
  await page.waitForTimeout(REQUEST_SETTLE_MS);
  assert.equal(await panel.getByText('Stale folder').count(),0);
  assert.equal(await current.isVisible(),true);
  assert.deepEqual(previews,Array.from({length:3},()=>['GET','fr','2']));
  assert.equal(writes.length,1,'Previewing an unsaved choice cannot persist it');
  await scope.selectOption({label:'TV default'});
  await answerConfirm(page, false);
  assert.equal(await language.inputValue(),'fr','A declined discard must retain the draft');
  await page.goto(origin+'/#/settings');
  await page.getByRole('heading',{level:1,name:'Settings',exact:true}).waitFor();
  await page.goto(origin+'/#/settings/metadatasource');
  await current.waitFor();
  assert.equal(await language.inputValue(),'fr');
  await page.setViewportSize({width:390,height:844});
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'TV folder preview must fit mobile');
  await save('fr');
  await panel.getByText(/Preferred language: French/).waitFor();
  assert.equal(await current.count(),0,'A saved revision retires prior previews');
  await language.selectOption('inherit');
  await preview.click();
  await panel.getByText('Höfn',{exact:true}).waitFor();
  await panel.getByRole('link',{name:'Naming',exact:true}).waitFor();
  assert.deepEqual(previews.at(-1),['GET','inherit','3']);
  revision++;
  await save('inherit');
  await panel.getByText('Settings changed.').waitFor();
  assert.equal(await preview.isDisabled(),true);
  await button('Reload settings').click();
  await answerConfirm(page);
  await panel.getByText('Settings changed.').waitFor({state:'hidden'});
  await panel.getByText(/Preferred language: French/).waitFor();
  await save('inherit');
  await panel.getByText(/Preferred language: Icelandic/).waitFor();
  assert.deepEqual(writes,[[null,{language:'is',revision:1}],[9,{language:'fr',revision:2}],
    [9,{language:'inherit',revision:3}],[9,{language:'inherit',revision:4}]]);
  assert.deepEqual(errors,[]);
} finally {await browser.close();}

// Exercise the same controls against the isolated native API. The calendar
// fixture has both domains and colliding IDs. No external metadata is needed.
if (process.env.UI_FIXTURE_JSON) {
  const fixture=JSON.parse(process.env.UI_FIXTURE_JSON);
  assert.equal(new URL(fixture.api).hostname,'127.0.0.1');
  const live=await launchChromium();
  try {
    const page=await live.newPage();
    page.setDefaultTimeout(20000);
    const errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    const seed=await page.request.post(origin+'/api/fixture/calendar-seed');
    assert.equal(seed.status(),200);
    const calendar=await seed.json();
    const api=async path=>{
      const response=await page.request.get(origin+'/api/v1/'+path);
      assert.equal(response.status(),200);
      return response.json();
    };
    const naming=await api('tv/config/naming');
    const format=await page.request.put(origin+'/api/v1/tv/config/naming',{
      data:{...naming,series_folder_format:'TV - {Series Title}'}
    });
    assert.equal(format.status(),200);
    await page.goto(origin+'/#/settings/metadatasource');
    const language=page.getByRole('combobox',{name:'Metadata language'});
    const save=page.getByRole('button',{name:'Save language'});
    await language.selectOption('is');
    await save.click();
    await page.getByText(/Preferred language: Icelandic/).waitFor();
    const list=await api('tv/series');
    const id=list.items[0].id;
    const title=id===calendar.series.harbor?'Port':'Journal';
    await page.getByRole('combobox',{name:'Apply to'}).selectOption({index:1});
    await page.getByRole('option',{name:'Use TV default (is)'}).waitFor({state:'attached'});
    await language.selectOption('fr');
    const preview=page.getByRole('button',{name:'Preview series folder'});
    const folder=page.getByText('TV - '+title+'-été-Nord',{exact:true});
    await preview.press('Enter');
    await folder.waitFor();
    assert.equal((await api('tv/metadata-source/'+id)).effective_language,'is');
    assert.equal((await api('tv/series')).items[0].title,list.items[0].title);
    await save.click();
    await page.getByText(/Preferred language: French/).waitFor();
    assert.equal(await folder.count(),0);
    assert.equal((await api('tv/metadata-source/'+id)).effective_language,'fr');
    assert.equal((await api('tv/metadata-source')).effective_language,'is');
    await page.setViewportSize({width:390,height:844});
    await preview.click();
    await folder.waitFor();
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'Translated title and folder fit on mobile');
    await page.setViewportSize({width:1280,height:900});
    // Reasoning (#908): Movie certification country moved from UI settings to Metadata options (#/settings/metadata).
    await page.goto(origin+'/#/settings/metadata');
    await page.getByLabel('Movie certification country').selectOption('gb');
    await page.getByRole('button',{name:'Save metadata options'}).click();
    await page.getByText('Metadata options saved.').waitFor();
    await page.goto(origin+'/#/settings/ui');
    await page.getByLabel('Show high-contrast Calendar labels for movies').check();
    await page.getByRole('button',{name:'Save UI settings'}).click();
    await page.getByText('Library preferences saved.').waitFor();
    const prefs=await api('config/ui');
    assert.equal(prefs.certification_country,'gb');
    assert.deepEqual(prefs.color_impaired_domains,['movies']);
    await page.goto(origin+'/#/calendar');
    for (const reload of [false,true]) {
      if(reload)await page.reload();
      await page.locator('li.entry.movies.enhanced .status span:not(.sr-only):not([aria-hidden])').first().waitFor();
      await page.locator('li.entry.tv').first().waitFor();
      assert.equal(await page.locator('li.entry.tv.enhanced').count(),0);
    }
    await page.goto(origin+'/#/settings/ui');
    await page.getByLabel('Show high-contrast Calendar labels for movies').uncheck();
    await page.getByLabel('Show high-contrast Calendar labels for TV').check();
    await page.getByRole('button',{name:'Save UI settings'}).click();
    await page.getByText('Library preferences saved.').waitFor();
    assert.deepEqual((await api('config/ui')).color_impaired_domains,['tv']);
    await page.goto(origin+'/#/calendar');
    await page.locator('li.entry.tv.enhanced .status span:not(.sr-only):not([aria-hidden])').first().waitFor();
    await page.locator('li.entry.movies').first().waitFor();
    assert.equal(await page.locator('li.entry.movies.enhanced').count(),0);
    assert.deepEqual(errors,[]);
    console.log('TV language and translated folders, movie country and scoped Calendar settings verified with library fixture.');
  } finally {await live.close();}
}
