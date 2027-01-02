import { watchConfirms } from './playwright.mjs';
// Owned library_ui_fixture only: real HTTP and real clicks against the real import-list router.
// Bulk edit and delete (api.014, ui.012): selection, one change applied to every list, a concurrent
// change that makes the batch apply nothing, mixed-domain guidance, keyboard cancel, delete selected,
// and 390 px layout. Every claim is read back through the import-list API.
import assert from 'node:assert/strict';
import {join} from 'node:path';
import {screenshotDir} from './screenshots.mjs';
const { launchChromium } = await import('./playwright.mjs');
const origin=process.env.UI_URL,fixture=JSON.parse(process.env.UI_FIXTURE_JSON||'{}');
assert.equal(new URL(origin).hostname,'127.0.0.1');
assert.ok(fixture.list_origin&&fixture.tv_path&&fixture.movie_path,'fixture must provide list_origin, tv_path and movie_path');
const artifacts=await screenshotDir('import-lists-bulk');
const browser=await launchChromium();
const page=await (await browser.newContext({viewport:{width:1280,height:1000}})).newPage();page.setDefaultTimeout(20000);
const errors=[];page.on('pageerror',e=>errors.push(e.message));
const dialogs=[];void watchConfirms(page, message => { dialogs.push(message); return true; });
const panel=page.getByRole('region',{name:'Import lists',exact:true});
const bulk=page.getByRole('region',{name:'Bulk edit import lists',exact:true});
async function api(method,path,data,status=200){
 const r=await page.request[method](origin+path,{...(data===undefined?{}:{data}),timeout:10000});
 const ok=Array.isArray(status)?status.includes(r.status()):r.status()===status;
 assert.ok(ok,`${method} ${path}: ${r.status()} ${await r.text()}`);
 return r.status()===204?null:r.json();
}
const get=id=>api('get',`/api/v1/importlist/${id}`);
async function rootFolder(domain,path){
 const r=await page.request.post(`${origin}/api/v1/${domain}/root-folders`,{data:{path}});
 if(r.status()===201)return r.json();
 const all=await api('get',`/api/v1/${domain}/root-folders?limit=50`);
 return all.items.find(x=>x.path===path);
}
try{
 const profile=async(domain,name)=>api('post',`/api/v1/${domain}/quality-profiles`,{name,items:[{kind:'quality',quality_id:4,allowed:true}]},201);
 const tvProfile=await profile('tv','Bulk TV profile'),tvProfile2=await profile('tv','Bulk TV second');
 const movieProfile=await profile('movies','Bulk movie profile');
 const tvRoot=await rootFolder('tv',fixture.tv_path),movieRoot=await rootFolder('movies',fixture.movie_path);
 const tag=await api('post','/api/v1/tv/tags',{label:'bulk-tag'},[200,201]);
 const make=(name,media,profileId,rootId)=>api('post','/api/v1/importlist',{name,implementation:'custom',media_type:media,
   quality_profile_id:profileId,root_folder_id:rootId,enabled:true,settings:{url:`${fixture.list_origin}/feed/${media}`}},201);
 const a=await make('Bulk A','tv',tvProfile.id,tvRoot.id),b=await make('Bulk B','tv',tvProfile.id,tvRoot.id),m=await make('Bulk M','movies',movieProfile.id,movieRoot.id);

 await page.goto(`${origin}/#/settings/lists`);
 await panel.getByRole('checkbox',{name:'Select Bulk A',exact:true}).waitFor();
 const edit=panel.getByRole('button',{name:/^Edit selected/});
 assert.ok(await edit.isDisabled(),'nothing selected');
 // Keyboard selection of the first list, mouse for the second.
 await panel.getByRole('checkbox',{name:'Select Bulk A',exact:true}).focus();await page.keyboard.press('Space');
 await panel.getByRole('checkbox',{name:'Select Bulk B',exact:true}).check();
 assert.equal(await edit.textContent(),'Edit selected (2)');
 await edit.click();
 await bulk.waitFor();
 await bulk.getByLabel('Enabled',{exact:true}).selectOption('off');
 await bulk.getByLabel('Quality profile',{exact:true}).selectOption({label:'Bulk TV second'});
 await bulk.getByLabel('Tag change',{exact:true}).selectOption('add');
 await bulk.getByLabel('bulk-tag',{exact:true}).check();
 await bulk.getByLabel('Interval minutes',{exact:true}).fill('720');
 await page.screenshot({path:join(artifacts,'bulk-edit-form.png'),fullPage:true});
 await bulk.getByRole('button',{name:'Apply to selected',exact:true}).click();
 await panel.getByRole('status',{name:'Notice',exact:true}).filter({hasText:'Updated 2 import lists.'}).waitFor();
 for(const before of [a,b]){
   const after=await get(before.id);
   assert.deepEqual([after.enabled,after.quality_profile_id,after.interval_minutes,after.tag_ids,after.revision],
     [false,tvProfile2.id,720,[tag.id],before.revision+1],`bulk applied to ${before.name}`);
   assert.deepEqual(after.settings,before.settings,'per-list settings untouched');
 }
 assert.equal((await get(m.id)).revision,m.revision,'unselected list untouched');

 // A concurrent change makes the whole batch apply nothing.
 await panel.getByRole('checkbox',{name:'Select Bulk A',exact:true}).check();
 await panel.getByRole('checkbox',{name:'Select Bulk B',exact:true}).check();
 await edit.click();await bulk.waitFor();
 const bNow=await get(b.id);
 const input=({name,implementation,media_type,enabled,enable_automatic_add,search_on_add,monitor,quality_profile_id,root_folder_id,minimum_availability,series_type,season_folder,interval_minutes,tag_ids,settings,revision})=>
   ({name,implementation,media_type,enabled,enable_automatic_add,search_on_add,monitor,quality_profile_id,root_folder_id,minimum_availability,series_type,season_folder,interval_minutes,tag_ids,settings,revision});
 await api('put',`/api/v1/importlist/${b.id}`,{...input(bNow),name:'Bulk B renamed'});
 await bulk.getByLabel('Enabled',{exact:true}).selectOption('on');
 await bulk.getByRole('button',{name:'Apply to selected',exact:true}).click();
 await bulk.getByRole('alert').filter({hasText:'nothing was applied'}).waitFor();
 assert.equal((await get(a.id)).enabled,false,'the first list was not changed either');
 // Escape cancels from the keyboard.
 await bulk.getByLabel('Enabled',{exact:true}).focus();await page.keyboard.press('Escape');
 await bulk.waitFor({state:'detached'});

 // Switching the selection to movies clears the hidden TV-only value instead of refusing Apply.
 await page.reload();await panel.getByRole('checkbox',{name:'Select Bulk M',exact:true}).waitFor();
 await panel.getByRole('checkbox',{name:'Select Bulk A',exact:true}).check();
 await edit.click();await bulk.waitFor();
 await bulk.getByLabel('Series type',{exact:true}).selectOption({label:'Anime'});
 await panel.getByRole('checkbox',{name:'Select Bulk M',exact:true}).check();
 await panel.getByRole('checkbox',{name:'Select Bulk A',exact:true}).uncheck();
 await bulk.getByLabel('Minimum availability',{exact:true}).waitFor();
 await bulk.getByLabel('Enabled',{exact:true}).selectOption('off');
 const mBefore=await get(m.id);
 await bulk.getByRole('button',{name:'Apply to selected',exact:true}).click();
 await panel.getByRole('status',{name:'Notice',exact:true}).filter({hasText:'Updated 1 import list.'}).waitFor();
 assert.deepEqual([(await get(m.id)).enabled,(await get(m.id)).revision],[false,mBefore.revision+1],'movie list edited without the hidden series type');

 // A committed bulk edit whose response is lost: selection stays locked while it is pending, the
 // outcome is reported as unknown (never "nothing was applied"), and Reload reconciles it.
 const bulkPath=url=>url.pathname==='/api/v1/importlist/bulk';
 const unknown=panel.getByText('Write outcome unknown. Reload before another write.');
 const reloadLists=panel.getByRole('button',{name:'Reload import lists',exact:true});
 let release;const held=new Promise(r=>{release=r;});let committed=0;
 await page.route(bulkPath,async route=>{await held;const r=await route.fetch();committed=r.status();await route.abort('failed');});
 for(const n of ['Bulk A','Bulk B renamed'])await panel.getByRole('checkbox',{name:`Select ${n}`,exact:true}).check();
 await edit.click();await bulk.waitFor();
 await bulk.getByLabel('Enabled',{exact:true}).selectOption('on');
 const [aBefore,bBefore]=[await get(a.id),await get(b.id)];
 await bulk.getByRole('button',{name:'Apply to selected',exact:true}).click();
 const selectA=panel.getByRole('checkbox',{name:'Select Bulk A',exact:true});
 await page.waitForFunction(()=>document.querySelector('input[aria-label="Select Bulk A"]')?.disabled===true);
 assert.equal(await selectA.isDisabled(),true,'selection is locked while the bulk request is pending');
 release();
 await unknown.waitFor();
 assert.equal(committed,200,'the edit committed before its response was lost');
 assert.equal(await bulk.count(),0,'the editor closes; the panel owns the unknown outcome');
 assert.equal(await panel.getByText(/nothing was applied/i).count(),0,'a lost response is never reported as a rollback');
 assert.equal(await selectA.isDisabled(),true,'writes stay locked until reconciled');
 await page.unroute(bulkPath);
 await reloadLists.click();
 await panel.getByRole('status',{name:'Notice',exact:true}).filter({hasText:'can’t confirm the bulk change was saved'}).waitFor();
 await unknown.waitFor({state:'hidden'});
 for(const before of [aBefore,bBefore]){const after=await get(before.id);assert.deepEqual([after.enabled,after.revision],[true,before.revision+1]);}

 // Mixed selection: domain-specific settings are explained, not offered.
 await page.reload();await panel.getByRole('checkbox',{name:'Select Bulk M',exact:true}).waitFor();
 for(const n of ['Bulk A','Bulk M'])await panel.getByRole('checkbox',{name:`Select ${n}`,exact:true}).check();
 await edit.click();await bulk.waitFor();
 await bulk.getByText('belong to one media type').waitFor();
 assert.equal(await bulk.getByLabel('Quality profile',{exact:true}).count(),0);
 await page.setViewportSize({width:390,height:900});
 assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),'no horizontal overflow at 390px');
 await page.screenshot({path:join(artifacts,'bulk-mixed-390.png'),fullPage:true});
 await page.setViewportSize({width:1280,height:1000});

 // Delete the selection after confirmation, losing the response: Reload proves both were deleted.
 await page.route(bulkPath,async route=>{const r=await route.fetch();committed=r.status();await route.abort('failed');});
 await bulk.getByRole('button',{name:'Delete selected',exact:true}).click();
 await unknown.waitFor();
 assert.equal(committed,204,'the delete committed before its response was lost');
 await page.unroute(bulkPath);
 await reloadLists.click();
 await panel.getByRole('status',{name:'Notice',exact:true}).filter({hasText:'The 2 selected import lists were deleted.'}).waitFor();
 // The confirmation names the selection in the panel's display order, not the click order.
 assert.match(dialogs.at(-1),/^Delete 2 import lists \(/);
 for(const n of ['"Bulk A"','"Bulk M"'])assert.ok(dialogs.at(-1).includes(n),`${n} named in: ${dialogs.at(-1)}`);
 const left=(await api('get','/api/v1/importlist')).items.map(l=>l.name);
 assert.deepEqual(left,['Bulk B renamed']);
 assert.deepEqual(errors,[],'no page errors');
 console.log('Import lists bulk browser passed: keyboard+mouse selection, one change applied to both TV lists (enabled, profile, tag add, interval) with revisions and settings read back, unselected list untouched, concurrent rename made the batch apply nothing, Escape cancel, domain switch clears hidden TV values, selection locked while pending, lost edit and delete responses reported unknown and reconciled by Reload, mixed-domain guidance, 390px no overflow.');
}finally{await browser.close();}
