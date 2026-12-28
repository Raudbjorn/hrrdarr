import assert from 'node:assert/strict';
import {launchChromium} from './playwright.mjs';

// UI-only fixture. The library API integration test uses real snapshots and writes.
const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage();
  page.setDefaultTimeout(5000);
  const defaults={layout:'table',sort:'title',descending:false,limit:25,filters:[]};
  const errors=[],writes=[],reads=[];
  page.on('pageerror',error=>errors.push(error.message));
  const movies=[1,2,3].map(tmdb_id=>({tmdb_id,title:'Movie '+tmdb_id,year:2000+tmdb_id}));
  let current=movies;
  let stale=true;
  let revision=3,refreshStatus='queued',pending=null,postersReady=false;
  // A 1×1 PNG. Posters exist only once a refresh has registered them.
  const PNG=Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=','base64');
  const now=Math.floor(Date.now()/1000);
  const AUTOMATIC='00000000-0000-4000-8000-000000000002';
  const command=(id='00000000-0000-4000-8000-000000000001',origin='manual')=>({id,name:'refresh_discovery',origin,status:refreshStatus,attempts:1,created_at:now,started_at:now,completed_at:null,error_code:null,trending:null,popular:null,recommendations:null});
  const feed=()=>({revision,refreshed_at:now-7200,trending_at:now-7200,popular_at:now-7200,recommendations_at:null,stale:false,refresh:pending});
  await page.route('**/api/**',async route=>{
    const request=route.request(),url=new URL(request.url());
    const send=items=>route.fulfill({json:{items,total:items.length,limit:25,offset:0}});
    if(url.pathname.startsWith('/api/v1/artwork/movie/'))
      return postersReady?route.fulfill({contentType:'image/png',body:PNG}):route.fulfill({status:404,json:{}});
    switch(url.pathname){
      case '/api/v1/config/ui':
        return route.fulfill({json:{revision:1,library:{default_domain:'tv',tv:defaults,movies:defaults}}});
      case '/api/v1/tv/series':return send([]);
      case '/api/v1/movies/root-folders':return send([{id:8,media_type:'movies',path:'/films'}]);
      case '/api/v1/movies/quality-profiles':return send([{id:9,name:'HD'}]);
      case '/api/v1/movies/tags':return route.fulfill({json:[{id:4,label:'kids'},{id:6,label:'4k'}]});
      case '/api/v1/movies/discover/refresh-commands':return route.fulfill({status:202,json:command()});
      case '/api/v1/movies/discover/refresh-commands/'+command().id:
        refreshStatus='succeeded';revision++;postersReady=true;
        return route.fulfill({json:command()});
      case '/api/v1/movies/discover/refresh-commands/'+AUTOMATIC:
        pending=null;refreshStatus='succeeded';revision++;
        return route.fulfill({json:command(AUTOMATIC,'automatic')});
      case '/api/v1/movies/discover':{
        if(request.method()==='GET'){
          reads.push(url.searchParams);
          const q=url.searchParams.get('q')??'';
          const lists=url.searchParams.get('lists')!=='false';
          const items=current.filter(m=>m.title.includes(q)&&(lists||m.tmdb_id===3))
            .map(m=>({...m,folder:m.title+' ('+m.year+')',folder_final:true,list_count:m.tmdb_id===3?0:2,imdb_id:null,trending:m.tmdb_id!==2,popular:false,recommended:m.tmdb_id===3,recommended_by:m.tmdb_id===3?2:0}));
          return route.fulfill({json:{items,total:items.length,limit:25,offset:0,feed:feed()}});
        }
        const body=request.postDataJSON();
        writes.push(body);
        if(stale)return route.fulfill({status:409,json:{error:{message:'Movie selection changed.'}}});
        const ids=body.movies.map(m=>m.tmdb_id);
        current=current.filter(m=>!ids.includes(m.tmdb_id));
        return route.fulfill({json:{added:body.action==='add'?[20,21]:[],excluded:body.action==='exclude'?ids:[],searches:body.search_on_add?[20,21]:[]}});
      }
      default:return route.fulfill({status:404,json:{}});
    }
  });
  await page.goto(origin+'/#/add/discover');
  const button=name=>page.getByRole('button',{name,exact:true});
  await page.getByRole('heading',{name:'Discover movies'}).waitFor();
  // Freshness and per-source badges; a missing poster falls back to a placeholder.
  await page.getByText(/Suggestions refreshed 2 h ago \(Trending 2 h ago, popular 2 h ago, recommended never\)/).waitFor();
  await page.getByText('Recommended by 2 library movies').waitFor();
  assert.equal(await page.locator('.badge',{hasText:/^Trending$/}).count(),2);
  await page.getByText('No poster').first().waitFor();
  // Turning a source off reloads without it; the other sources stay on.
  await page.getByRole('checkbox',{name:'Import lists'}).uncheck();
  await page.getByText(/^1 available/).waitFor();
  assert.equal(reads.at(-1).get('lists'),'false');
  assert.equal(reads.at(-1).has('trending'),false);
  await page.getByRole('checkbox',{name:'Import lists'}).check();
  await page.getByText(/^3 available/).waitFor();
  // With every source off nothing stays listed or selected; turning one on again reloads.
  const sourceBoxes=['Import lists','Trending','Popular','Recommended'].map(name=>page.getByRole('checkbox',{name,exact:true}));
  for(const box of sourceBoxes.slice(0,3))await box.uncheck();
  await page.getByText(/^1 available/).waitFor();
  await page.getByRole('checkbox',{name:/Movie 3/}).check();
  await page.getByText(/1 selected/).waitFor();
  await sourceBoxes[3].uncheck();
  await page.getByText('Choose at least one source.').waitFor();
  assert.equal(await page.getByRole('checkbox',{name:/Movie \d/}).count(),0);
  assert.equal(await page.getByText(/ available · /).count(),0);
  for(const box of sourceBoxes)await box.check();
  await page.getByText(/^3 available · 0 selected/).waitFor();
  // An explicit refresh runs as a command; discovery reloads at the new revision when it settles.
  const fetching=page.getByText('Fetching trending, popular and recommended movies…');
  await button('Refresh suggestions').click();
  await fetching.waitFor();
  await fetching.waitFor({state:'detached'});
  await page.getByText(/^3 available/).waitFor();
  assert.equal(revision,4);
  // Posters that failed before the refresh are tried again once it settles.
  await page.locator('.poster img').first().waitFor();
  assert.equal(await page.getByText('No poster').count(),0);
  await page.getByRole('searchbox',{name:'Movie title'}).fill('Movie 1');
  await button('Filter movies').click();
  await page.getByText(/1 available/).waitFor();
  await button('Select this page').click();
  assert.equal(await button('Add selected movies').isDisabled(),true);
  page.once('dialog',dialog=>dialog.accept());
  await button('Exclude selected movies').click();
  await page.getByText(/Movie selection changed/).waitFor();
  assert.equal(await button('Exclude selected movies').count(),0);
  stale=false;
  await page.getByRole('searchbox',{name:'Movie title'}).fill('');
  await button('Filter movies').click();
  await page.getByText(/3 available/).waitFor();
  for(const id of [1,2])await page.getByRole('checkbox',{name:new RegExp('Movie '+id)}).check();
  await page.getByRole('combobox',{name:'Movie root'}).selectOption({label:'/films'});
  await page.getByRole('combobox',{name:'Movie profile'}).selectOption({label:'HD'});
  await page.getByRole('combobox',{name:'Minimum availability'}).selectOption('announced');
  await page.getByText('/films/Movie 1 (2001)').waitFor();
  // The preview lists every default before the add is confirmed; search needs monitoring.
  const preview=page.getByRole('region',{name:/Settings for 2 movies/});
  const row=async label=>preview.locator('dt',{hasText:label}).locator('xpath=following-sibling::dd[1]').textContent();
  assert.equal(await row('Search'),'No search');
  await page.getByRole('checkbox',{name:'kids'}).check();
  await page.getByRole('checkbox',{name:'Search on add'}).check();
  await page.getByRole('checkbox',{name:'Monitor movies'}).uncheck();
  assert.equal(await page.getByRole('checkbox',{name:'Search on add'}).isDisabled(),true);
  assert.equal(await row('Search'),'No search');
  await page.getByRole('checkbox',{name:'Monitor movies'}).check();
  for(const [label,value] of [['Root folder','/films'],['Quality profile','HD'],['Monitoring','Monitored'],['Minimum availability','Announced'],['Tags','kids'],['Search','Search for each added movie']])
    assert.equal(await row(label),value);
  await page.getByText(/a background search starts for it/).waitFor();
  await button('Add selected movies').click();
  await page.getByText('Added 2 movies to the library.').waitFor();
  assert.deepEqual(writes[1],{action:'add',movies:movies.slice(0,2),revision:4,quality_profile_id:9,root_folder_id:8,minimum_availability:'announced',monitored:true,tags:[4],search_on_add:true});
  await page.getByText(/1 available/).waitFor();
  await button('Select this page').click();
  page.once('dialog',dialog=>dialog.accept());
  await button('Exclude selected movies').click();
  await page.getByText(/No new movies/).waitFor();
  assert.deepEqual(writes[2],{action:'exclude',movies:movies.slice(2),revision:4});
  // A refresh queued elsewhere (here an automatic one) is followed, and discovery reloads after it.
  refreshStatus='queued';pending=command(AUTOMATIC,'automatic');
  await button('Refresh discovery').click();
  await fetching.waitFor();
  await fetching.waitFor({state:'detached'});
  await page.getByText(/Suggestions refreshed 2 h ago/).waitFor();
  assert.equal(revision,5);
  assert.equal(pending,null);
  assert.deepEqual(errors,[]);
} finally {await browser.close();}

// Run this second pass only with the isolated library_ui_fixture manifest.
// Its Custom list and metadata servers are both loopback fixtures.
if (process.env.UI_FIXTURE_JSON) {
  const fixture=JSON.parse(process.env.UI_FIXTURE_JSON);
  for (const url of [fixture.api,fixture.list_origin]) {
    assert.equal(new URL(url).hostname,'127.0.0.1');
  }
  assert.ok(fixture.movie_path.startsWith(fixture.scratch+'/'));
  const live=await launchChromium();
  try {
    const page=await live.newPage();
    page.setDefaultTimeout(20000);
    const errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    const api=async(method,path,data,status=200)=>{
      const response=await page.request[method](origin+'/api/v1/'+path,{data,timeout:20000});
      assert.equal(response.status(),status,method+' '+path+' returned '+response.status());
      return response.json();
    };
    const profile=await api('post','movies/quality-profiles',{
      name:'Discovery HD',items:[{kind:'quality',quality_id:4,allowed:true},{kind:'quality',quality_id:3,allowed:true}]
    },201);
    const roots=await api('get','movies/root-folders?limit=50');
    const root=roots.items.find(r=>r.path===fixture.movie_path)
      ?? await api('post','movies/root-folders',{path:fixture.movie_path},201);
    const list=await api('post','importlist',{
      name:'Snapshot',implementation:'custom',media_type:'movies',enable_automatic_add:false,
      quality_profile_id:profile.id,root_folder_id:root.id,settings:{url:fixture.list_origin+'/feed/movies'}
    },201);
    await api('post','importlist/'+list.id+'/sync',undefined,202);
    const deadline=Date.now()+30000;
    let candidates;
    do {
      candidates=await api('get','movies/discover');
      if (candidates.total===2) break;
      await page.waitForTimeout(250);
    } while(Date.now()<deadline);
    assert.deepEqual(candidates.items.map(m=>m.tmdb_id),[202,203]);
    await page.goto(origin+'/#/add/discover');
    const button=name=>page.getByRole('button',{name,exact:true});
    await page.getByRole('checkbox',{name:/Search movie 202/}).check();
    await page.getByRole('combobox',{name:'Movie root'}).selectOption({label:root.path});
    await page.getByRole('combobox',{name:'Movie profile'}).selectOption({label:profile.name});
    await page.getByRole('combobox',{name:'Minimum availability'}).selectOption('announced');
    await page.getByRole('checkbox',{name:'Monitor movies'}).uncheck();
    const expectedPath=root.path+'/'+candidates.items[0].folder;
    await page.getByText(expectedPath).waitFor();
    // Let the actual add commit, then lose its acknowledgment. Refresh must
    // remove the added member from discovery without resubmitting the batch.
    let writes=0,status;
    await page.route('**/api/v1/movies/discover',async route=>{
      if(route.request().method()!=='POST'||route.request().postDataJSON().action!=='add')return route.continue();
      writes++;
      status=(await route.fetch()).status();
      await route.abort('failed');
    });
    await button('Add selected movies').click();
    await page.getByText(/Refresh discovery and check the library/).waitFor();
    assert.equal(status,200);
    assert.equal(await button('Add selected movies').count(),0);
    await button('Refresh discovery').click();
    await page.getByText(/1 available/).waitFor();
    await button('Select this page').click();
    page.once('dialog',dialog=>dialog.accept());
    await button('Exclude selected movies').click();
    await page.getByText(/No new movies/).waitFor();
    await page.getByText('Excluded 1 movie from import lists.').waitFor();
    const added=(await api('get','movies?limit=100')).items.filter(movie=>[202,203].includes(movie.tmdb_id));
    assert.equal(writes,1);
    assert.deepEqual(added.map(movie=>movie.tmdb_id),[202]);
    assert.equal(added[0].path,expectedPath);
    assert.equal(added[0].monitored,false);
    assert.equal(added[0].settings.minimum_availability,'announced');
    assert.equal(added[0].settings.quality_profile_id,profile.id);
    const excluded=await api('get','importlist/exclusions?media_type=movies');
    assert.deepEqual(excluded.items.map(row=>row.external_id),[203]);
    assert.equal((await api('get','movies/discover')).total,0);
    assert.deepEqual(errors,[]);
    console.log('Discovery verified on the library fixture with a lost add reply and exclusion readback.');
  } finally { await live.close(); }
}
