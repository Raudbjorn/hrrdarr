// Real Svelte panels and HTTP clients. The fixture controls the read order
// without relying on polling delays or a running instance.
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { launchChromium } from './playwright.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const cacheDir = await mkdtemp(join(tmpdir(), 'hrr-panel-races-'));
const panels = `<script>
  import WantedPanel from './lib/WantedPanel.svelte';
  import QueueOverview from './lib/QueueOverview.svelte';
  let version = $state(0);
</script>
<button onclick={() => version++}>Change provider version</button>
{#snippet clientControls()}{/snippet}
<QueueOverview schedules={[]} providerVersion={version} {clientControls} disabled={false} onrefresh={() => {}} />
<WantedPanel kind="missing" onkind={() => {}} />`;
const server = await createServer({
  root, cacheDir, configFile:false, logLevel:'error',
  plugins:[{name:'panel-fixture',enforce:'pre',load(id){
    if(id===join(root,'src/App.svelte')) return panels;
  }},svelte()],
  server:{host:'127.0.0.1',port:0,hmr:false}
});
let browser;
try {
  await server.listen();
  browser = await launchChromium();
  const page = await browser.newPage();
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on('pageerror',error=>errors.push(error.message));
  const clientId = 'c0000000-0000-4000-8000-000000000001';
  const indexerId = 'c0000000-0000-4000-8000-000000000002';
  const wantedOffsets = [], queueOffsets = [];
  let resumeWanted, resumeQueue;
  const queueGate = new Promise(resolve => { resumeQueue=resolve; });
  const wantedGate = new Promise(resolve => { resumeWanted=resolve; });
  await page.route('**/api/**',async route=>{
    const request=route.request();
    const {pathname,searchParams:q}=new URL(request.url());
    const offset=Number(q.get('offset')??0);
    if(pathname==='/api/v1/config/ui'){
      const defaults={layout:'table',sort:'title',descending:false,limit:25,filters:[]};
      return route.fulfill({json:{revision:1,library:{default_domain:'tv',tv:defaults,movies:defaults}}});
    }
    if(pathname.endsWith('/providers')){
      const clients=q.has('enabled_clients');
      const provider={id:clients?clientId:indexerId,revision:1,name:clients?'Fixture client':'Fixture indexer',
        enabled:true,priority:1,has_credentials:false,settings:{implementation:clients?'qbittorrent':'torznab',
        endpoint:'http://127.0.0.1',tv:{enable_automatic_search:true},movies:null}};
      return route.fulfill({json:{items:[provider],limit:clients?4:25,total:1,offset:0}});
    }
    if(pathname.endsWith('/wanted/missing')){
      const n=wantedOffsets.push(offset);
      if(n===3) await wantedGate;
      const row={target:{media_type:'episode',id:offset+1},series_id:1,series_title:'Harbor',series_type:'standard',
        season:1,number:offset+1,title:offset?'Later episode':'First episode',monitored:true,effective_monitored:true,
        series_monitored:true,season_monitored:true,air_date_utc:'2020-01-01T00:00:00Z',file:null,cutoff:null};
      return route.fulfill({json:{media_type:'tv',kind:'missing',items:n===3?[]:[row],total:n>=3?50:51,offset,limit:50,
        sort:'air_date',direction:'asc',monitored:'monitored',evaluated_at:1,diagnostics:{}}});
    }
    if(pathname==='/api/v1/rss/candidates'){
      return route.fulfill({json:{items:[],total:0,limit:25,offset}});
    }
    if(pathname.endsWith('/parse')) return route.fulfill({json:{parsed:{quality_name:'HDTV',languages:['English']},custom_formats:[{name:'Surround'}],custom_format_score:12}});
    if(pathname.endsWith('/queue')){
      const n=queueOffsets.push(offset);
      if(n===3) await queueGate;
      const download={hash:'a'.repeat(40),domain:'tv',name:'Download '+n,status:'downloading',progress:0.5,category:'tv',size_bytes:1024,remaining_bytes:512,eta_seconds:3600};
      const observation={download,association:null,receipt_id:null,client_actions:[],last_control:null,
        processing:null,failed:false,can_mark_failed:false};
      return route.fulfill({json:{target:{provider_id:clientId,media_type:'tv'},provider_revision:1,
        items:[3,6].includes(n)?[]:[observation],total:26,limit:25,offset,observed_at:1,command_id:null,failed_at:n===1?3601:null,refresh_error:n===1?'refresh_failed':null}});
    }
    errors.push(pathname);
    return route.fulfill({status:404,json:{}});
  });
  await page.goto(server.resolvedUrls.local[0]);
  const button=name=>page.getByRole('button',{name,exact:true});
  const check=page.getByLabel('Select all on this page',{exact:true});
  await button('Next Wanted page').click();
  await page.getByText('Later episode',{exact:false}).first().waitFor();
  await page.getByRole('combobox',{name:/^Wanted search indexer/}).selectOption(indexerId);
  await check.check();
  const search=button('Search selected (1)');
  assert.equal(await search.isEnabled(),true);
  await button('Reload list').click();
  assert.equal(await search.isDisabled(),true,'A reload must exclude concurrent search admission');
  resumeWanted();
  await page.getByText('First episode',{exact:false}).first().waitFor();
  assert.deepEqual(wantedOffsets,[0,50,50,0]);
  assert.equal(await check.isChecked(),false);

  // The warning belongs to the dated client scope even when command history is filtered.
  const warning=page.getByRole('alert').filter({hasText:'Fixture client · TV · Refresh failed'});
  await warning.waitFor();
  for(const [name,value] of [['Quality','HDTV'],['Languages','English'],['Custom formats','Surround (12)']]){
    await page.getByRole('columnheader',{name,exact:true}).first().waitFor();
    await page.getByRole('cell',{name:value,exact:true}).waitFor();
  }
  // Align with formatSeconds(...) in frontend/src/lib/instant.ts (medium date & time style).
  const times=await page.evaluate(()=>[3601,1].map(n=>new Intl.DateTimeFormat(undefined,{dateStyle:'medium',timeStyle:'medium'}).format(new Date(n*1000))));
  assert.equal(await page.getByRole('progressbar',{name:'Download 1'}).getAttribute('value'),'0.5');
  // ETA is relative to the client observation, even when the snapshot is stale.
  await page.getByText('ETA '+times[0],{exact:true}).waitFor();
  for(const text of [...times,'authentication and protocol settings','earlier observation']) assert.ok((await warning.innerText()).includes(text));
  await button('Next observations').click();
  await page.getByText('Download 2').waitFor();
  assert.equal(await warning.count(),0,'A fresh snapshot clears the warning');
  const oldRequest=page.waitForRequest(r=>new URL(r.url()).pathname.endsWith('/queue'));
  await button('Reload client downloads').click();
  const stale=await oldRequest;
  await button('Change provider version').click();
  await page.getByText('Download 4').waitFor();
  resumeQueue();
  await (await stale.response()).finished();
  await page.evaluate(()=>new Promise(done=>requestAnimationFrame(()=>requestAnimationFrame(done))));
  await button('Reload client downloads').click();
  await page.getByText('Download 5').waitFor();
  assert.deepEqual(queueOffsets,[0,25,25,25,25],'A stale empty page cannot reset the replacement effect');
  await button('Reload client downloads').click();
  await page.getByText(/Queue changed/).waitFor();
  await button('Reload client downloads').click();
  await page.getByText('Download 7').waitFor();
  assert.deepEqual(queueOffsets.slice(-2),[25,0],'A current empty page still resets the offset');
  // Changing sort or order in single-scope mode must reset the server offset to page 1.
  await button('Next observations').click();
  await page.getByText('Download 8').waitFor();
  assert.equal(queueOffsets.at(-1),25);
  await page.getByLabel('Sort downloads by').selectOption('progress');
  await page.getByText('Download 9').waitFor();
  assert.equal(queueOffsets.at(-1),0,'Changing sort must reset server offset to 0');
  await button('Next observations').click();
  await page.getByText('Download 10').waitFor();
  assert.equal(queueOffsets.at(-1),25);
  await page.getByLabel('Download order').selectOption('desc');
  await page.getByText('Download 11').waitFor();
  assert.equal(queueOffsets.at(-1),0,'Changing sort order must reset server offset to 0');
  assert.deepEqual(errors,[]);
  console.log('PASS Wanted same-query reload and Queue superseded empty-page recovery.');
} finally {
  await browser?.close();
  await server.close();
  await rm(cacheDir,{recursive:true,force:true});
}
