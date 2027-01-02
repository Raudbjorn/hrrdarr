import { answerConfirm } from './playwright.mjs';
import assert from 'node:assert/strict';
import { launchChromium } from './playwright.mjs';

// UI-only fixture. tests/library_api.rs exercises the V3 -> native query boundary.
const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage();
  page.setDefaultTimeout(5000);
  const errors=[], requests=[];
  page.on('pageerror',e=>errors.push(e.message));
  const defaults={layout:'table',sort:'title',descending:false,limit:25,filters:[]};
  const view=field=>({...defaults,display:{language:'en',locale:'en-US',time_zone:'UTC',date_style:'full',
    time_style:'twenty_four',theme:'light',unmonitored:false,columns:['files',field]}});
  let stale=false, conflict=false, tagsOffline=false;
  const writes=[], bulk=[], tagEdits=[];
  let incomplete=false, oversized=false;
  const title=(media_type,id)=>({id,media_type,title:media_type+' match '+id,settings:{},statistics:{file_count:0,size_on_disk:0}});
  await page.route('**/api/**',async route=>{
    const url=new URL(route.request().url());
    const path=url.pathname;
    if(path==='/api/v1/config/ui')return route.fulfill({json:{revision:1,library:{default_domain:'tv',tv:view('network'),movies:view('studio')}}});
    if(path.endsWith('/editor') && route.request().method()==='PUT'){
      const input=route.request().postDataJSON();
      const domain=path.split('/')[3];
      if(input.patch.tags){
        tagEdits.push({domain,...input});
        return route.fulfill({json:input.ids.map(id=>({...title(domain,id),tag_ids:input.patch.tags.ids}))});
      }
      bulk.push({domain,...input});
      return route.fulfill({json:input.ids.map(id=>({...title(domain,id),monitored:input.patch.monitored}))});
    }
    const owner=/^\/api\/v1\/(tv\/series|movies)\/(\d+)$/.exec(path);
    if(owner)return route.fulfill({json:{...title(owner[1]==='movies'?'movies':'tv',Number(owner[2])),tag_ids:[]}});
    if(path.endsWith('/tags')){
      if(tagsOffline)return route.fulfill({status:503,json:{error:{message:'Tags offline.'}}});
      const media_type=path.split('/')[3];
      return route.fulfill({json:[{id:8,label:'one',media_type},{id:9,label:'two',media_type}]});
    }
    if(path.endsWith('/quality-profiles')){
      const offset=Number(url.searchParams.get('offset'));
      return route.fulfill({json:{offset,total:2,limit:1,items:[{id:1+offset,name:'Profile '+(1+offset)}]}});
    }
    if(path.endsWith('/root-folders')){
      return route.fulfill({json:{offset:0,total:1,limit:50,items:[{path:'/roots/'+path.split('/')[3]}]}});
    }
    if(path.includes('/custom-filters') && route.request().method()!=='GET'){
      const method=route.request().method();
      const payload=method==='DELETE'?null:route.request().postDataJSON();
      writes.push({method,path,payload,revision:url.searchParams.get('revision')});
      if(conflict)return route.fulfill({status:409,json:{error:{code:'saved_filter_changed',message:'Stale version.'}}});
      if(method==='DELETE')return route.fulfill({status:204,body:''});
      return route.fulfill({status:method==='POST'?201:200,json:{
        ...payload,id:3,view:path.includes('/tv/')?'series':'movie',unsupported:null,
        revision:(method==='POST'?'c':'d').repeat(64),criteria:['Title contains Alpha','Monitored']
      }});
    }
    if(path.endsWith('/custom-filters')) {
      const view=path.includes('/tv/')?'series':'movie';
      return route.fulfill({json:[
        {id:1,label:'Watching',view,revision:'a'.repeat(64),criteria:['Monitored'],unsupported:null},
        {id:2,label:'Future',view,revision:'b'.repeat(64),criteria:[],unsupported:'Unsupported comparison.'},
        {id:4,label:'Paged',view,revision:'e'.repeat(64),criteria:['Title contains match'],unsupported:null},
        {id:5,label:'Wrong list',view:'history',revision:'f'.repeat(64),criteria:[],unsupported:'Other list.'}
      ]});
    }
    if(['/api/v1/tv/series','/api/v1/movies'].includes(path)){
      const media_type=path.endsWith('movies')?'movies':'tv';
      const params=Object.fromEntries(url.searchParams);
      requests.push({media_type,...params});
      if(params.saved_filter && stale)return route.fulfill({status:409,json:{error:{message:'Saved filter changed.'}}});
      if(params.saved_filter==='4'){
        const total=oversized?201:28,limit=Number(params.limit),offset=Number(params.offset);
        const items=Array.from({length:total},(_,i)=>title(media_type,i+1)).slice(offset,offset+limit);
        if(incomplete && limit===200)items.pop();
        return route.fulfill({json:{items,total,offset,limit}});
      }
      const items=params.saved_filter?[]:[{id:1,media_type,title:media_type+' title',tag_ids:[8],settings:{},
        columns:{[params.columns]:'Harbor Media'},statistics:{file_count:0,size_on_disk:0}}];
      return route.fulfill({json:{items,total:items.length,limit:25,offset:0}});
    }
    return route.fulfill({status:404,json:{}});
  });
  for(const [domain,hash] of [['tv','tv/series'],['movies','movies']]){
    await page.goto(origin+'/#/'+hash);
    const field=domain==='tv'?'network':'studio';
    await page.getByRole('cell',{name:'Harbor Media'}).waitFor();
    const sort=page.getByRole('combobox',{name:'Sort by',exact:true});
    assert.equal(await sort.locator(`option[value="${domain==='tv'?'studio':'network'}"]`).count(),0);
    for(const key of [field,'title']){
      const loaded=page.waitForResponse(r=>new URL(r.url()).searchParams.get('sort')===key);
      await sort.selectOption(key);
      await loaded;
      assert.equal(requests.at(-1).columns,field);
    }
    await page.getByLabel('Select '+domain+' title').check();
    // A failed first read is not an empty catalogue. Reopening loads labels without Reload.
    const toggleTags=page.getByText('Edit library tags',{exact:true});
    const panel=page.getByRole('region',{name:'Library tags',exact:true});
    tagsOffline=true;
    await toggleTags.click();
    await panel.getByRole('alert').waitFor();
    assert.equal(await panel.getByText(/No tags. Create tags/).count(),0);
    await toggleTags.click();
    tagsOffline=false;
    await toggleTags.click();
    await panel.getByLabel('one',{exact:true}).waitFor();
    await panel.getByText(domain+' title: one',{exact:true}).waitFor();
    await toggleTags.click();
    await page.getByText('Saved list filters',{exact:true}).click();
    await page.getByText(/Future .*Unsupported comparison/).waitFor();
    const dropdown=page.getByRole('combobox',{name:'List filter'});
    assert.equal(await dropdown.locator('option[value="2"]').isDisabled(),true);
    assert.equal(await dropdown.locator('option[value="5"]').count(),0);
    await dropdown.selectOption('4');
    const action=name=>page.getByRole('button',{name,exact:true});
    await action('Apply list filter').click();
    await page.getByText('28 matches',{exact:true}).waitFor();
    await action('Next library page').click();
    await page.getByLabel('Select '+domain+' match 28',{exact:true}).waitFor();
    await action('Apply list filter').click();
    await page.getByLabel('Select '+domain+' match 1',{exact:true}).waitFor();
    assert.equal(requests.at(-1).offset,'0');
    incomplete=true;
    await action('Select all 28 matches').click();
    await page.getByText(/result changed or was incomplete/).waitFor();
    assert.equal(await action('Monitor selected').count(),0);
    incomplete=false;
    await action('Select all 28 matches').press('Enter');
    await page.getByText('28 selected across all pages').waitFor();
    assert.deepEqual(requests.at(-1),{media_type:domain,saved_filter:'4',filter_revision:'e'.repeat(64),
      sort:'title',limit:'200',offset:'0'});
    await action('Next library page').click();
    const lastMatch=page.getByLabel('Select '+domain+' match 28',{exact:true});
    await lastMatch.waitFor();
    assert.equal(await lastMatch.isChecked(),true);
    // The tag editor accepts 25 titles, all on the previous page in this selection.
    const tail=[26,27,28].map(id=>page.getByLabel('Select '+domain+' match '+id,{exact:true}));
    for(const box of tail)await box.uncheck();
    await action('Edit tags for selection').click();
    const tags=page.getByRole('region',{name:'Library tags',exact:true});
    await tags.getByText(/Current assignments loaded/).waitFor();
    assert.equal(await tags.getByRole('checkbox',{checked:true}).count(),25);
    await tags.getByLabel('one',{exact:true}).check();
    await action('Apply tags').click();
    await tags.getByText('Tags saved for 25 library items.').waitFor();
    assert.deepEqual(tagEdits.at(-1),{domain,ids:Array.from({length:25},(_,i)=>i+1),patch:{tags:{mode:'add',ids:[8]}}});
    await page.getByText('Edit library tags',{exact:true}).click();
    for(const box of tail)await box.check();
    await action('Monitor selected').click();
    await page.getByText('Updated monitoring for 28 selected titles.').waitFor();
    assert.deepEqual(bulk.at(-1),{domain,ids:Array.from({length:28},(_,i)=>i+1),patch:{monitored:true}});
    // Reasoning (#905): The 200-title UI bulk ceiling was lifted via chunked multi-page capture
    // (200 per read) and sequential 200-title bulk editor batches. Selecting all 201 matches now
    // succeeds across 2 read chunks and monitors them in 2 editor PUTs (200 + 1).
    oversized=true;
    await action('Refresh library').click();
    await action('Select all 201 matches').click();
    await page.getByText('201 selected across all pages').waitFor();
    await action('Monitor selected').click();
    await page.getByText('Updated monitoring for 201 selected titles across 2 batches.').waitFor();
    assert.deepEqual(bulk.slice(-2).map(entry=>entry.ids.length),[200,1]);
    oversized=false;
    await dropdown.selectOption('1');
    await page.getByRole('button',{name:'Apply list filter'}).click();
    await page.getByText('0 matches',{exact:true}).waitFor();
    const last=requests.at(-1);
    assert.equal(last.media_type,domain);
    assert.equal(last.saved_filter,'1');
    assert.equal(last.filter_revision,'a'.repeat(64));
    assert.equal(last.offset,'0');
    assert.equal(await page.getByText('Monitor selected',{exact:true}).count(),0);
    stale=true;
    await page.getByRole('button',{name:'Refresh library'}).click();
    await page.getByText(/Saved filter changed/).waitFor();
    assert.equal(await page.getByLabel('Select '+domain+' title').count(),0);
    stale=false;
    await page.getByRole('button',{name:'Clear saved filter'}).click();
    await page.getByLabel('Select '+domain+' title').waitFor();
    assert.equal(requests.at(-1).saved_filter,undefined);
    assert.equal(requests.at(-1).filter_revision,undefined);
    await page.getByRole('button',{name:'New list filter'}).click();
    await page.getByLabel('Filter name').fill('Local filter');
    await page.getByRole('combobox',{name:'Condition 1'}).selectOption('field');
    await page.getByRole('combobox',{name:'Field 1',exact:true}).selectOption(field);
    await page.getByLabel('Value 1',{exact:true}).fill('Harbor Media');
    await page.getByRole('button',{name:'Add condition'}).click();
    await page.getByRole('combobox',{name:'Condition 2'}).selectOption('title_contains');
    await page.getByLabel('Title 2',{exact:true}).fill('Alpha');
    await page.getByRole('button',{name:'Save list filter'}).click();
    await page.getByText('List filter saved.').waitFor();
    const path='/api/v1/'+domain+'/custom-filters';
    assert.deepEqual(writes.at(-1),{method:'POST',path,revision:null,payload:{label:'Local filter',revision:null,conditions:[
      {operator:'field',value:{field,comparison:'equal',values:['Harbor Media']}},{operator:'title_contains',value:'Alpha'}
    ]}});
    await page.getByRole('button',{name:'Edit list filter'}).click();
    await page.getByLabel('Filter name').fill('Changed');
    assert.equal(await page.getByRole('combobox',{name:'Field 1',exact:true}).inputValue(),field);
    await page.getByRole('combobox',{name:'Condition 1'}).selectOption('title_contains');
    await page.getByLabel('Title 1',{exact:true}).fill('Alpha');
    await page.getByRole('combobox',{name:'Condition 2'}).selectOption('year_after');
    await page.getByLabel('Year 2',{exact:true}).fill('1999');
    await page.getByRole('button',{name:'Save list filter'}).click();
    await page.getByText('List filter saved.').waitFor();
    assert.deepEqual(writes.at(-1),{method:'PUT',path:path+'/3',revision:null,payload:{label:'Changed',revision:'c'.repeat(64),conditions:[
      {operator:'title_contains',value:'Alpha'},{operator:'year_after',value:1999}
    ]}});
    await page.getByRole('button',{name:'Edit list filter'}).click();
    const first=page.getByRole('combobox',{name:'Condition 1'});
    assert.equal(await first.locator('option[value="type_includes"]').count(),domain==='tv'?1:0);
    tagsOffline=true;
    await first.selectOption('tag_includes');
    await page.getByRole('button',{name:'Retry options'}).waitFor();
    assert.equal(await page.getByRole('button',{name:'Save list filter'}).isDisabled(),true);
    tagsOffline=false;
    await page.getByRole('button',{name:'Retry options'}).click();
    await page.getByRole('listbox',{name:/Values 1/}).selectOption(['8','9']);
    await page.getByRole('combobox',{name:'Condition 2'}).selectOption('profile_excludes');
    await page.getByRole('listbox',{name:/Values 2/}).selectOption('2');
    await page.getByRole('button',{name:'Add condition'}).click();
    await page.getByRole('combobox',{name:'Condition 3'}).selectOption('root_includes');
    await page.getByRole('listbox',{name:/Values 3/}).selectOption('/roots/'+domain);
    conflict=true;
    await page.getByRole('button',{name:'Save list filter'}).click();
    await page.getByText(/Stale version.*reload filters/).waitFor();
    assert.deepEqual(writes.at(-1).payload.conditions,[
      {operator:'tag_includes',value:[8,9]},
      {operator:'profile_excludes',value:[2]},
      {operator:'root_includes',value:['/roots/'+domain]}
    ]);
    assert.equal(await page.getByRole('button',{name:'Save list filter'}).isDisabled(),true);
    assert.equal(await page.getByRole('button',{name:'Delete list filter'}).isDisabled(),true);
    await page.getByRole('button',{name:'Cancel filter edit'}).click();
    conflict=false;
    await page.getByRole('button',{name:'Edit list filter'}).click();
    await page.getByRole('button',{name:'Delete list filter'}).click();
    await answerConfirm(page);
    await page.getByText('List filter deleted.').waitFor();
    assert.deepEqual(writes.at(-1),{method:'DELETE',path:path+'/3',revision:'d'.repeat(64),payload:null});
  }
  // Reasoning (#905): Each domain now executes the 28-title bulk edit plus the 2-batch (200 + 1)
  // oversized 201-title edit (3 editor PUTs per domain x 2 domains = 6).
  assert.equal(bulk.length,6);
  assert.deepEqual(errors,[]);
} finally {await browser.close();}
