// Run with library_ui_fixture. A saved movie list exposes the media and status badges.
import assert from 'node:assert/strict';
import axe from 'axe-core';
import {launchChromium} from './playwright.mjs';

const origin=process.env.UI_URL;
const fixture=JSON.parse(process.env.UI_FIXTURE_JSON);
for(const url of [origin,fixture.api,fixture.list_origin])assert.equal(new URL(url).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage();
  page.setDefaultTimeout(15000);
  await page.addInitScript({content:axe.source});
  await page.goto(origin+'/#/settings/lists');
  const panel=page.getByRole('region',{name:'Import lists',exact:true});
  await panel.getByLabel('Implementation',{exact:true}).selectOption({label:'Custom list'});
  await panel.getByLabel('List media type',{exact:true}).selectOption('movies');
  await panel.getByRole('button',{name:'Add list',exact:true}).click();
  const form=panel.getByRole('form',{name:'Add Custom list'});
  await form.getByLabel('Name',{exact:true}).fill('Contrast movies');
  await form.getByLabel(/^List URL/).fill(fixture.list_origin+'/feed/movies');
  await form.getByLabel('Enable automatic add',{exact:true}).uncheck();
  await form.getByRole('button',{name:'Save',exact:true}).click();
  await panel.getByText('Import list "Contrast movies" saved.').waitFor();
  await panel.getByRole("button",{name:"Sync now Contrast movies",exact:true}).click();
  await panel.getByText(/^Succeeded: fetched 2,/).waitFor();
  await panel.getByRole("button",{name:"Items Contrast movies",exact:true}).click();
  // Item badges sit on a separate surface inside the expanded list.
  await panel.getByRole("list",{name:"List items"}).locator(".badge").nth(1).waitFor();
  const failures=[];
  for(const [route,selector] of [
    ['/settings/lists','.badge[aria-label="Media type Movies"]'],
    ['/add/import','.steps li[aria-current=step]'],
    ['/settings/naming','#preview-standard_episode_format:not(:empty)'],
  ]){
    await page.goto(origin+'/#'+route);
    await page.locator(selector).waitFor();
    for(const theme of ['light','dark']){
      const nodes=await page.evaluate(async theme=>{
        document.documentElement.dataset.theme=theme;
        const report=await window.axe.run({runOnly:['color-contrast']});
        return report.violations.flatMap(v=>v.nodes.map(n=>n.target.join(' ')));
      },theme);
      if(nodes.length)failures.push({route,theme,nodes});
    }
  }
  assert.deepEqual(failures,[]);
} finally {await browser.close();}
