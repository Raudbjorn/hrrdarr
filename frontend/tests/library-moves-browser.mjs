import { answerConfirm } from './playwright.mjs';
import assert from 'node:assert/strict';
import {launchChromium} from './playwright.mjs';

// Intercept every API request. No filesystem actions are issued by this UI test.
const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  for(const [domain,detailMove] of [['movies',true],['tv',true],['tv',false],['movies',false]]){
    const page=await browser.newPage();
    page.setDefaultTimeout(5000);
    const errors=[],writes=[],defaults={layout:'table',limit:25,filters:[],sort:'title',descending:false};
    page.on('pageerror',error=>errors.push(error.message));
    const tv=domain==='tv',collection=tv?'tv/series':'movies',base='/api/v1/'+domain+'/library-moves';
    const key='742bfdeb-9080-4584-8f19-7758246b877a';
    const roots=['/current','/new'].map((path,i)=>({id:i+1,path,media_type:domain,accessible:true,writable:true}));
    const ids=Array.from({length:tv&&!detailMove?25:2},(_,i)=>i+1);
    const titles=ids.map(id=>({id,title:'Title '+id,path:'/current/Title '+id,media_type:domain,
      monitored:true,statistics:{size_on_disk:100,file_count:1},settings:{profile_name:null,quality_profile_id:null},tag_ids:[],seasons:[]}));
    let blocked=true,phase='preview',readCount=0,accepted=false,plans=[];
    const receipt=()=>({id:key,media_type:domain,items:plans.map((owner_id,index)=>({
      owner_id,source:'/current/Title '+owner_id,destination:'/new/Title '+owner_id,recovery:'/current/.hrrdarr-recovery-'+owner_id,
      bytes:100,file_count:1,phase:blocked&&index===0?'blocked':phase,error_code:blocked&&index===0?'already_in_folder':phase==='attention'?'library_move_conflict':null
    }))});
    await page.route('**/api/**',async route=>{
      const request=route.request(),path=new URL(request.url()).pathname;
      const send=json=>route.fulfill({json});
      const list=items=>send({items,offset:0,total:items.length,limit:25});
      if(path==='/api/v1/config/ui')return send({revision:1,library:{default_domain:domain,tv:defaults,movies:defaults}});
      if(path==='/api/v1/'+collection){readCount++;return list(titles);}
      if(path==='/api/v1/episodes')return list([]);
      if(path==='/api/v1/'+collection+'/1')return send(titles[0]);
      if(path==='/api/v1/'+domain+'/root-folders')return list(roots);
      if(path===base&&request.method()==='GET')return send(accepted?[key]:[]);
      if(path==='/api/v1/'+domain+'/rename-folder-preview')return send({
        folder_format:'{Title}',items:[{existing_path:titles[0].path,new_path:'/current/Formatted'}]
      });
      if(path===base+'/preview'){
        const input=request.postDataJSON();
        plans=input.owner_ids;
        writes.push(input);
        return send(receipt());
      }
      if(path===base){
        writes.push(request.postDataJSON());
        accepted=true;
        phase=tv&&!detailMove?'attention':'queued';
        // A lost response must leave a discoverable receipt, never an automatic re-submit.
        return tv&&!detailMove?route.abort('failed'):send(receipt());
      }
      if(path===base+'/'+key)return send(receipt());
      if(path===base+'/'+key+'/retry'||path===base+'/'+key+'/cancel'){
        assert.equal(request.method(),'POST');
        writes.push(path);
        phase=tv&&!detailMove?'moving':'cancelled';
        return send(receipt());
      }
      if(path.endsWith('/tags'))return send([]);
      if(path.endsWith('/quality-profiles'))return list([]);
      return route.fulfill({status:404,json:{}});
    });
    await page.goto(origin+'/#/'+collection+(tv&&!detailMove?'':'/1'));
    const panel=page.getByRole('region',{name:'Library folder moves'});
    const button=name=>page.getByRole('button',{name,exact:true});
    if(tv&&!detailMove){
      await button('Select titles on this page').click();
      await button('Move selected folders').click();
    }else await button('Move folder').click();
    await panel.getByRole('combobox',{name:'Destination root'}).selectOption({label:'/new'});
    if(detailMove||!tv){
      await page.waitForFunction(()=>Array.from(document.querySelectorAll('input')).some(i=>i.value==='Formatted'));
      await panel.getByLabel('Destination folder name').fill('Custom name');
    }else await panel.getByLabel('Use configured folder naming').check();
    await button('Preview move').click();
    await panel.getByText(/No folders queued/).waitFor();
    assert.equal(await button('Confirm folder move').count(),0);
    await panel.getByText(tv?'The series is already in this folder.':'The movie is already in this folder.').waitFor();
    // Only single-owner previews can override the suggested folder.
    assert.deepEqual(writes[0],tv&&!detailMove
      ? {owner_ids:ids,destination_root_id:2,apply_naming:true}
      : {owner_ids:[1],destination_root_id:2,apply_naming:false,folder_name:'Custom name'});
    blocked=false;
    await button('Preview move').click();
    await panel.getByText('/current/.hrrdarr-recovery-1',{exact:true}).waitFor();
    assert.equal(await button('Confirm folder move').isDisabled(),true);
    await panel.getByLabel(/I confirm all source/).check();
    await button('Confirm folder move').click();
    if(detailMove){
      // Only the detail header proves the new path is visible outside the receipt before reload.
      const detail=page.getByRole('article',{name:'Library detail'});
      await panel.getByText(/#1 · queued/).waitFor();
      await detail.getByText('/current/Title 1',{exact:true}).waitFor();
      titles[0].path='/new/Title 1';
      phase='complete';
      await button('Refresh receipt').click();
      await panel.getByText(/#1 · complete/).waitFor();
      await detail.getByText('/new/Title 1',{exact:true}).waitFor();
      assert.deepEqual(writes.slice(2),[{preview_id:key,confirm:true}]);
      assert.deepEqual(errors,[]);
      await page.close();
      continue;
    }
    if(tv){
      await panel.getByText(/Check this receipt/).waitFor();
      await button('Refresh receipt').click();
      await panel.getByText(/Preserve existing copies/).waitFor();
      await button('Retry folders needing attention').click();
      await answerConfirm(page, false);
      assert.equal(writes.length,3);
      await button('Retry folders needing attention').click();
      await answerConfirm(page);
      await panel.getByText(/#1 · moving/).waitFor();
      const before=readCount;
      const refreshed=page.waitForResponse(r=>new URL(r.url()).pathname==='/api/v1/'+collection);
      phase='complete';
      titles.forEach(item=>item.path=item.path.replace('/current/','/new/'));
      await panel.getByText(/#2 · complete/).waitFor();
      await refreshed;
      assert.ok(readCount>before);
    }else{
      await button('Cancel queued folders').click();
      await answerConfirm(page);
      await panel.getByText(/#1 · cancelled/).waitFor();
    }
    assert.deepEqual(writes.slice(2),[{preview_id:key,confirm:true},base+'/'+key+(tv?'/retry':'/cancel')]);
    await page.reload();
    await page.getByText('Folder moves and receipts',{exact:true}).click();
    await button('Open receipt').click();
    await panel.getByText(tv?/#1 · complete/:/#1 · cancelled/).waitFor();
    assert.equal(writes.length,4);
    assert.deepEqual(errors,[]);
    await page.close();
  }
} finally {await browser.close();}
