// Run against a fresh library_ui_fixture. Seed only the tag required to create an auto tagging rule.
import assert from 'node:assert/strict';
import {launchChromium} from './playwright.mjs';

const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
assert.equal(new URL(JSON.parse(process.env.UI_FIXTURE_JSON).api).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage();
  page.setDefaultTimeout(15000);
  assert.ok((await page.request.post(origin+'/api/v1/tv/tags',{data:{label:'draft-test'}})).ok());
  const unload=()=>page.evaluate(()=>!window.dispatchEvent(new Event('beforeunload',{cancelable:true})));
  const prompts=[];
  let discard=false;
  page.on('dialog',async dialog=>{
    prompts.push(dialog.message());
    if(discard)await dialog.accept();else await dialog.dismiss();
  });
  for(const [route,nav,create,field] of [
    ['naming','Naming domain',null,'Standard episode format'],
    ['customformats','Custom format media type','New custom format','Format name'],
    ['autotagging','Auto tagging media type','New rule','Rule name'],
  ]){
    await page.goto(origin+'/#/settings/'+route);
    const toggle=page.getByRole('navigation',{name:nav});
    const movies=toggle.getByRole('button',{name:'Movies',exact:true});
    const tv=toggle.getByRole('button',{name:'TV',exact:true});
    if(create)await page.getByRole('button',{name:create,exact:true}).click();
    const input=page.getByLabel(field,{exact:true});
    const original=await input.inputValue();
    assert.equal(await unload(),false,route+' untouched');
    const json=page.getByLabel('Custom format JSON',{exact:true});
    if(route==='customformats'){
      await page.getByText('Import or export JSON',{exact:true}).click();
      await json.fill('{"name":"pending"}');
      assert.equal(await unload(),true,'a paste alone must be protected');
      await movies.click();
      assert.equal(await json.inputValue(),'{"name":"pending"}');
      await json.fill('');
      assert.equal(await unload(),false);
    }
    await input.fill(original+' EDITED');
    assert.equal(await unload(),true,route+' edited');
    const before=prompts.length;
    await tv.click();
    assert.equal(prompts.length,before,'clicking the active domain keeps the draft');
    await movies.click();
    assert.equal(prompts.length,before+1);
    assert.equal(await input.inputValue(),original+' EDITED');
    assert.equal(await tv.getAttribute('aria-pressed'),'true');
    discard=true;
    await movies.click();
    discard=false;
    assert.equal(await movies.getAttribute('aria-pressed'),'true');
    assert.equal(await unload(),false,route+' discarded');
  }
} finally {await browser.close();}
