// Isolated library_ui_fixture. Actual rule previews and writes for both domains,
// then synthetic batch boundaries for stop, partial failure and malformed replies.
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';

const origin=process.env.UI_URL;
const fixture=JSON.parse(process.env.UI_FIXTURE_JSON);
for (const url of [origin,fixture.api]) assert.equal(new URL(url).hostname,'127.0.0.1');
const browser=await launchChromium();
const page=await browser.newPage({viewport:{width:1280,height:900}});
page.setDefaultTimeout(10000);
const panel=page.getByRole('region',{name:'Auto tagging settings'});
const button=name=>panel.getByRole('button',{name,exact:true});
const errors=[],writes=[];
page.on('pageerror',error=>errors.push(error.message));
page.on('request',r=>{
  if (r.url().endsWith('/autotagging/reapply') && r.method()==='POST') writes.push(r.postDataJSON());
});
async function api(method,path,data) {
  const response=await page.request.fetch(origin+'/api/'+path,{method,data});
  assert.ok(response.ok(),await response.text());
  return response.json();
}
const review=()=>button('Preview reapply').click();
const saved=()=>panel.getByText(/Finished reapplying rules/).waitFor();
const rule=(name,id,genre)=>({
  name,remove_tags_automatically:true,tag_ids:[id],
  specifications:[{name:'Genres',required:true,negate:false,condition:{implementation:'genre',values:[genre]}}]
});
try {
  const seed=await api('POST','fixture/collections-seed');
  assert.equal(seed.series_id,seed.movie_id);
  for(const domain of ['tv','movies']) {
    const rules='v1/'+domain+'/autotagging';
    const target='v1/'+(domain==='tv'?'tv/series':'movies')+'/'+seed.series_id;
    const label=domain==='tv'?'TV series':'movie';
    const priorWrites=writes.length;
    const selectScope=async()=>{
      await page.goto(origin+'/#/settings/autotagging');
      if(domain==='movies') await button('Movies').click();
      await panel.getByText('No auto tagging rules in this media type.').waitFor();
    };
    if(domain==='movies') await page.setViewportSize({width:390,height:844});
    await selectScope();
    // A new installation needs a tag first. The link should lead to the real
    // editor, where a tag saved in this media type enables rule creation.
    assert.ok(await button('Preview reapply').isDisabled());
    await panel.getByRole('link',{name:'Tags',exact:true}).press('Enter');
    const editor=page.getByRole('region',{name:'Tags settings'});
    await editor.getByRole('button',{name:domain==='tv'?'TV':'Movies',exact:true}).click();
    await editor.getByLabel('Tag label').fill('auto-'+domain);
    await editor.getByRole('button',{name:'Create tag',exact:true}).click();
    await editor.getByText('Tag saved.',{exact:true}).waitFor();
    const tag=(await api('GET','v1/'+domain+'/tags')).find(t=>t.label==='auto-'+domain);
    assert.ok(tag);
    await selectScope();
    await review();
    await panel.getByText(/No rules to reapply/).waitFor();
    assert.ok(await button('New rule').isEnabled());
    assert.equal(writes.length,priorWrites);
    // The preview must replace the stale on-screen list with its own policy.
    const created=await api('POST',rules,rule('Drama '+domain,tag.id,'Drama'));
    const before=writes.length;
    await review();
    await panel.getByText('Drama '+domain,{exact:true}).waitFor();
    await button('Cancel reapply').click();
    assert.equal(writes.length,before);
    await review();
    // Each competing edit must use the saved revision. Only the reapply preview is stale.
    const updated=await api('PUT',rules+'/'+created.id,{...rule('Updated '+domain,tag.id,'Drama'),revision:created.revision});
    await button('Reapply to 1 '+label).click();
    await panel.getByRole('alert').filter({hasText:'rules changed'}).waitFor();
    assert.deepEqual((await api('GET',target)).tag_ids,[]);
    await review();
    await panel.getByText('Updated '+domain,{exact:true}).waitFor();
    await button('Reapply to 1 '+label).press('Enter');
    await saved();
    assert.deepEqual((await api('GET',target)).tag_ids,[tag.id]);
    if(domain==='tv') assert.deepEqual((await api('GET','v1/movies/'+seed.movie_id)).tag_ids,[]);
    await api('PUT',rules+'/'+created.id,{...rule('No longer matches '+domain,tag.id,'comedy'),revision:updated.revision});
    await review();
    await button('Reapply to 1 '+label).click();
    await saved();
    assert.deepEqual((await api('GET',target)).tag_ids,[]);
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  }

  const endpoint=origin+'/api/v1/movies/autotagging/reapply';
  const policy=await api('GET','v1/movies/autotagging/reapply');
  let scenario='empty',calls=[];
  let release;
  const gate=new Promise(resolve=>{release=resolve;});
  await page.route(endpoint,async route=>{
    if(route.request().method()==='GET' && scenario==='empty') return route.fulfill({json:{...policy,total:0,through_id:0}});
    if(route.request().method()==='GET') return route.fulfill({json:{...policy,total:3,through_id:42}});
    const request=route.request().postDataJSON();
    calls.push(request);
    if(scenario==='stop') await gate;
    if(request.after_id===20 && scenario==='lost') return route.abort('failed');
    if(request.after_id===20 && scenario==='conflict') return route.fulfill({status:409,json:{error:'stale rules'}});
    return route.fulfill({json:request.after_id===0 ?
      {examined:2,changed:1,next_after_id:20} :
      {examined:1,changed:0,next_after_id:scenario==='repeated'?20:null}});
  });
  // A real saved movie policy can outlive the last title. Offer a way to
  // add a movie instead of a zero-title confirmation.
  await review();
  const addMovie=panel.getByRole('link',{name:'Add a movie'});
  await addMovie.waitFor();
  assert.equal(await addMovie.getAttribute('href'),'#/add/movies');
  assert.equal(await panel.getByRole('button',{name:/^Reapply to/}).count(),0);
  await button('Cancel reapply').click();
  assert.deepEqual(calls,[]);
  for(scenario of ['success','stop','conflict','repeated','lost']) {
    calls=[];
    await review();
    await button('Reapply to 3 movies').click();
    if(scenario==='stop') {
      await button('Stop after this batch').click();
      release();
      await panel.getByText(/Stopped after examining 2 movies/).waitFor();
    } else if(scenario==='success') {
      await panel.getByText(/Examined 3 of 3 previewed, changed 1/).waitFor();
    } else {
      await panel.getByRole('alert').filter({hasText:'Confirmed batches examined 2 movies and changed 1.'}).waitFor();
      if(scenario!=='conflict') {
        assert.ok(await button('Preview reapply').isDisabled());
        await button('Reload rules').click();
      }
    }
    assert.deepEqual(calls,(scenario==='stop'?[0]:[0,20]).map(after_id=>({revision:policy.revision,through_id:42,after_id})));
  }
  assert.deepEqual(errors,[]);
} finally {await browser.close();}
