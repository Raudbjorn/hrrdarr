import assert from 'node:assert/strict';
import {launchChromium} from './playwright.mjs';

// UI-only intercepted API. tests/freebox_protocol.rs owns the client transport.
const origin=process.env.UI_URL;
assert.equal(new URL(origin).hostname,'127.0.0.1');
const browser=await launchChromium();
try {
  const page=await browser.newPage();
  page.setDefaultTimeout(4500);
  const errors=[],writes=[];
  page.on('pageerror',error=>errors.push(error.message));
  const defaults={layout:'table',sort:'title',descending:false,limit:25,filters:[]};
  const endpoint='https://mafreebox.freebox.fr:443/api/v1';
  const template={implementation:'freebox',supported_media:['tv','movies'],priority:1,enabled:false,presets:[],
    defaults:{kind:'label_torrent_client',recent_priority:'last',older_priority:'last',add_paused:false,tags:[],endpoint_hint:endpoint}};
  await page.route('**/api/**',async route=>{
    const request=route.request(),url=new URL(request.url());
    const send=json=>route.fulfill({json});
    switch(url.pathname){
      case '/api/v1/config/ui':return send({revision:1,library:{default_domain:'tv',tv:defaults,movies:defaults}});
      case '/api/v1/providers/schema':return send({templates:url.searchParams.get('kind')==='download_client'?[template]:[]});
      case '/api/v1/tv/tags':case '/api/v1/movies/tags':return send([]);
      case '/api/v1/tv/series':case '/api/v1/providers':return send({items:[],total:0,offset:0,limit:25});
      case '/api/v1/providers/test-draft':
        writes.push(request.postDataJSON().config);
        return send({source:null,result:{domains:['tv','movies'],client_version:'fixture',warnings:[]}});
      default:return route.fulfill({status:404,json:{}});
    }
  });
  await page.goto(origin+'/#/settings/providers');
  await page.getByRole('button',{name:'New provider',exact:true}).click();
  const editor=page.getByRole('article',{name:'Provider editor'});
  const field=name=>editor.getByLabel(new RegExp('^'+name));
  const test=()=>editor.getByRole('button',{name:'Test draft'}).click();
  assert.equal(await field('Endpoint').inputValue(),endpoint);
  await field('Name').fill('Freebox fixture');
  await field('TV download category').fill('tv');
  await field('TV recent priority').selectOption('first');
  await field('TV add paused').check();
  await field('Movie scope').check();
  await field('Movie download category').fill('films');
  await field('Credential action').selectOption('replace');
  await field('App ID').fill('fixture.app');
  assert.equal(await field('App token').getAttribute('type'),'password');
  await field('App token').fill('fixture-only');
  await field('Freebox destination directory').fill('/disk/tv');
  await test();
  await page.getByText(/A Freebox destination directory belongs to one scope/).waitFor();
  assert.equal(writes.length,0);
  await field('Freebox destination directory').fill('');
  await test();
  await page.getByText(/Draft test passed/).waitFor();
  assert.deepEqual(writes[0].credentials,{kind:'username_password',username:'fixture.app',password:'fixture-only'});
  assert.deepEqual(writes[0].settings,{implementation:'freebox',endpoint,directory:null,
    tv:{category:'tv',recent_priority:'first',older_priority:'last',add_paused:true,tags:[]},
    movies:{category:'films',recent_priority:'last',older_priority:'last',add_paused:false,tags:[]}});
  await field('Movie scope').uncheck();
  await field('Freebox destination directory').fill('/disk/tv');
  await test();
  await page.getByText(/Draft test passed/).waitFor();
  assert.equal(writes[1].settings.directory,'/disk/tv');
  assert.equal(writes[1].settings.tv.category,'freebox');
  assert.equal(writes[1].settings.movies,null);
  assert.deepEqual(errors,[]);
} finally {await browser.close();}
