import assert from 'node:assert/strict';
import axe from 'axe-core';
import {launchChromium} from './playwright.mjs';

const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const defaults={layout:'table',limit:25,filters:[],sort:'title',descending:false};
const titles=Array.from({length:6},(_,i)=>({id:i+1,title:'Series '+(i+1),media_type:'tv',
  path:'/tv/'+(i+1),monitored:true,statistics:{size_on_disk:100,file_count:1},settings:{},tag_ids:[],seasons:[]}));
const browser=await launchChromium();
try {
  for(const width of [1280,375]){
    const page=await browser.newPage({viewport:{width,height:850},hasTouch:true});
    page.setDefaultTimeout(15000);
    const errors=[];
    page.on("pageerror",error=>errors.push(error.message));
    await page.addInitScript({content:axe.source});
    await page.route('**/api/**',route=>{
      const path=new URL(route.request().url()).pathname;
      const send=json=>route.fulfill({json});
      const list=items=>send({items,total:items.length,limit:25,offset:0});
      if(path==='/api/v1/config/ui')return send({revision:1,library:{default_domain:'tv',tv:defaults,movies:defaults}});
      if(path==='/api/v1/tv/series')return list(titles);
      if(path==='/api/v1/tv/series/1')return send(titles[0]);
      if(path==='/api/v1/importlist/exclusions')return list([{id:1,media_type:'tv',external_id:12,title:'Excluded'}]);
      if(path.endsWith('/tags'))return send([]);
      if(path==='/api/v1/metadata-refresh/schedules')return send([{media_type:'tv',interval_seconds:3600,started_at:null}]);
      if(path==='/api/v1/providers/schema')return send({templates:[]});
      return list([]);
    });
    async function scan(){
      const failures=await page.evaluate(async()=>{
        const undersized=[...document.querySelectorAll('input[type=checkbox],input[type=radio],summary')]
          .filter(el=>el.checkVisibility() && (el.offsetWidth<24 || el.offsetHeight<24))
          .map(el=>el.outerHTML.slice(0,120));
        const report=await window.axe.run({runOnly:{type:'tag',values:['wcag22aa']}});
        return undersized.concat(report.violations.filter(v=>v.id==='target-size').flatMap(v=>v.nodes.map(n=>n.target)));
      });
      assert.deepEqual(failures,[],width+'px '+page.url());
    }
    for(const [route,selector] of [
      ['/','input[aria-label="Select Series 1"]'],
      ['/add/tv','input[aria-label="Select Series 1"]'],
      ['/tv/series/1','summary:has-text("Scene mapping refresh")'],
      ['/settings/providers','summary:has-text("Global indexer options")'],
      ['/settings/lists','[aria-label="Import list exclusions"] input[type=checkbox]'],
    ]){
      await page.goto(origin+'/#'+route);
      await page.locator(selector).first().waitFor();
      await scan();
      if(route!=='/')continue;
      for(const layout of ['table','posters']){
        if(layout==='posters')await page.getByRole('button',{name:'Posters',exact:true}).click();
        const box=page.locator(selector);
        // An edge tap should select the row even where a poster link sits behind the box.
        const url=page.url();
        await box.tap({position:{x:2,y:2}});
        assert.equal(await box.isChecked(),true);
        assert.equal(page.url(),url);
        await box.uncheck();
        if(layout==='posters')await scan();
      }
    }
    assert.deepEqual(errors,[]);
    await page.close();
  }
} finally {await browser.close();}
