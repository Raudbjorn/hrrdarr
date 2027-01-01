// Run from frontend with node tests/ranked-releases-browser.mjs.
import assert from 'node:assert/strict';
import {createServer} from 'vite';
import {launchChromium} from './playwright.mjs';
import {randomUUID} from 'node:crypto';

const server=await createServer({server:{port:0,hmr:false},plugins:[{
  name:'release-panel-fixture',
  resolveId(id){if(id==='/panel.js')return id;},
  load(id){if(id==='/panel.js')return `
    import {mount} from 'svelte';
    import Panel from '/src/lib/ReleaseSearchPanel.svelte';
    mount(Panel,{target:document.body,props:{target:{media_type:location.hash.slice(1),id:1},label:'Fixture',onsettings(){}}});
  `;}
}]});
let browser;
try {
  await server.listen();
  browser=await launchChromium();
  for(const media of ['episode','movie']){
    const page=await browser.newPage();
    page.setDefaultTimeout(8000);
    page.on('pageerror',e=>console.error(e));
    const providers=['A','B','Disabled'].map((name,i)=>{
      const scope={enable_interactive_search:i!==2};
      return {id:randomUUID(),name,revision:1,enabled:true,settings:{implementation:'newznab',tv:scope,movies:scope}};
    });
    const commands=new Map(),reviewed=[];
    const offer=i=>({metadata:{title:i?'Repack':'Original',published_at:'2026-12-01',size_bytes:null,seeders:null,leechers:null,peers:null},
      decision:{disposition:'accept',target:null,reasons:[],custom_formats:{format_ids:i?[4]:[],score:i*100},preference:[[[1,0,1,i*100],true,0,0,0],'']}});
    const list=items=>({items,limit:25,total:items.length,offset:0});
    await page.route('**/fixture',r=>r.fulfill({contentType:'text/html',body:'<body><script type="module" src="/panel.js"></script></body>'}));
    await page.route('**/api/v1/**',r=>{
      const req=r.request(),url=new URL(req.url()),path=url.pathname;
      const reply=json=>r.fulfill({json});
      if(path.endsWith('/custom-formats'))return reply([{id:4,name:'Repack/Proper'}]);
      if(path.endsWith('/providers')){
        const offset=Number(url.searchParams.get('offset'));
        return reply({items:providers.slice(offset,offset+1),total:3,offset,limit:1});
      }
      if(path.endsWith('/release-search')){
        const id=req.postDataJSON().provider_id;
        reviewed.push(id);
        return reply({items:[offer(providers.findIndex(p=>p.id===id))],next_query:null});
      }
      if(path.endsWith('/commands')){
        if(req.method()==='GET')return reply(list([...commands.values()]));
        const input=req.postDataJSON(),id=input.request_id;
        const command={...input,id,indexer_name:providers.find(p=>p.id===input.indexer_id).name,status:'succeeded',
          fetch_complete:true,fetched:1,selected_candidate_id:null,selected_candidate_reasons:[],selected_client_attempts:[]};
        commands.set(id,command);return reply(command);
      }
      if(path.endsWith('/results')){
        const id=path.split('/').at(-2);
        return reply(list([{...offer(Number(commands.get(id).indexer_name==='B')),command_id:id,id:randomUUID(),expires_at:2100000000}]));
      }
      return reply(commands.get(path.split('/').at(-1)));
    });
    await page.goto(server.resolvedUrls.local[0]+'fixture#'+media);
    await page.getByLabel(/^Search indexer/).selectOption('all');
    await page.getByText('Find releases',{exact:true}).click();
    await page.getByText('Repack/Proper').waitFor();
    assert.deepEqual(reviewed,providers.slice(0,2).map(p=>p.id));
    // Read the title column so the ordering check still covers every release in the new table.
    assert.deepEqual(await page.locator('tbody td:first-child strong').allTextContents(),['Repack','Original']);
    await page.getByLabel('Sort releases by').selectOption('Title');
    assert.deepEqual(await page.locator('tbody td:first-child strong').allTextContents(),['Original','Repack']);
    const panel=page.getByRole('region',{name:'Search and download'});
    await panel.getByLabel('Download search indexer').selectOption('all');
    assert.ok(await panel.getByText('Search and download best match',{exact:true}).isDisabled());
    await panel.getByText('Search to choose a download',{exact:true}).click();
    await panel.getByText('Repack/Proper').waitFor();
    assert.equal(commands.size,2);
    assert.deepEqual(await panel.locator('tbody td:first-child strong').allTextContents(),['Repack','Original']);
    await panel.getByRole('columnheader',{name:'Score'}).getByRole('button').click();
    await panel.getByRole('columnheader',{name:/Score/}).getByRole('button').click();
    assert.deepEqual(await panel.locator('tbody td:first-child strong').allTextContents(),['Original','Repack']);
    await panel.getByLabel('Filter releases').fill('rePACK');
    assert.deepEqual(await panel.locator('tbody td:first-child strong').allTextContents(),['Repack']);
    await panel.getByLabel('Decision',{exact:true}).selectOption('reject');
    await panel.getByText('No releases match these filters.').waitFor();
    await page.close();
  }
}finally{await browser?.close();await server.close();}
