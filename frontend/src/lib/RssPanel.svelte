<script lang="ts">
  import { formatSeconds } from './instant';
  import { onMount, untrack } from 'svelte';
  import {clientAttemptLabel,eligibleDownloadClient,indexerScope,isDownloadClient,isIndexer} from './provider-draft';
  import type { ApiPage, Provider, MediaDomain, RssTargetInput, RssCommand, RssCandidate, RssSchedule } from './api.generated';
  import { getProvider, listProviders, listRssCommands, createRssCommand, cancelRssCommand, listRssCandidates, listRssSchedules, saveRssSchedule } from './api';
  import { targetLabel } from './target-label';
  import { releaseReason } from './release-reasons';
  import { runAllRss } from './rss-all';
  let {openDelay,initial='tv'}:{openDelay:(domain:MediaDomain)=>void;initial?:MediaDomain}=$props();
  // The page starts with the media type of the event that opened it.
  let domain:MediaDomain=$state(untrack(()=>initial)), providers:ApiPage<Provider>|null=$state(null), indexer:Provider|null=$state(null), client:Provider|null=$state(null);
  let indexerId=$state(''),clientId=$state(''),interval=$derived(domain==='tv'?900:1800),enabled=$state(false),busy=$state(false),loadingProviders=$state(false),ready=$state(false),uncertain=$state(false),error=$state(''),notice=$state('');
  let commands:ApiPage<RssCommand>|null=$state(null),candidates:ApiPage<RssCandidate>|null=$state(null),schedules:RssSchedule[]=$state([]),commandOffset=$state(0),candidateOffset=$state(0);
  let alive=true,version=0,timer:ReturnType<typeof setTimeout>|undefined;
  const boundClientId=$derived(indexerScope(indexer,domain)?.download_client_id);
  const target:RssTargetInput|null=$derived.by(()=>indexer&&indexer.enabled&&indexerScope(indexer,domain)&&indexerScope(indexer,domain)?.enable_rss!==false&&(!clientId||eligibleDownloadClient(client,domain,indexer))?{media_type:domain,indexer_id:indexer.id,indexer_revision:indexer.revision,client_selection:clientId?{kind:'explicit',provider_id:client!.id,provider_revision:client!.revision}:{kind:'default'}}:null);
  const eligible=(p:Provider,kind:'indexer'|'client')=>p.enabled&&p.settings[domain]!==null&&(kind==='client'?isDownloadClient(p):isIndexer(p));
  const active=(c:RssCommand)=>['queued','running','retry_wait'].includes(c.status);
  function later(){clearTimeout(timer);if(alive&&!document.hidden)timer=setTimeout(()=>void read(),5000);}
  async function loadProviders(offset=0){
    const v=version;loadingProviders=true;
    const result=await listProviders(offset);if(!alive||v!==version)return;
    if(result.ok)providers=result.data;else error=result.error;
    if(indexer){const fresh=await getProvider(indexer.id);if(!alive||v!==version)return;indexer=fresh.ok&&eligible(fresh.data,'indexer')?fresh.data:null;indexerId=indexer?.id??'';}
    if(clientId){const fresh=await getProvider(clientId);if(!alive||v!==version)return;client=fresh.ok&&eligible(fresh.data,'client')?fresh.data:null;}
    if(alive&&v===version)loadingProviders=false;
  }
  function chooseIndexer(){indexer=providers?.items.find(p=>p.id===indexerId)??null;}
  async function read(explicit=false){
    if(busy||!alive||document.hidden)return;
    const v=version;busy=true;clearTimeout(timer);
    const [a,b,c]=await Promise.all([listRssCommands(domain,commandOffset),listRssCandidates(domain,candidateOffset),listRssSchedules()]);
    if(!alive||v!==version)return;
    ready=a.ok&&b.ok&&c.ok;
    if(a.ok)commands=a.data;else error=a.error;
    if(b.ok)candidates=b.data;else error=b.error;
    if(c.ok)schedules=c.data;else error=c.error;
    if(ready&&explicit){uncertain=false;error='';notice='RSS status checked. Inspect recorded commands and receipts before another action.';}
    busy=false;later();
  }
  function scope(){++version;clearTimeout(timer);busy=false;ready=false;uncertain=false;indexer=null;client=null;indexerId='';clientId='';commands=null;candidates=null;commandOffset=0;candidateOffset=0;error='';notice='';void loadProviders();void read();}
  async function runAll(){
    if(busy||loadingProviders||!ready||uncertain)return;
    busy=true;clearTimeout(timer);error='';notice='';
    const v=version;
    const current=()=>alive&&v===version;
    const result=await runAllRss(domain,listProviders,createRssCommand,current);
    if(!current())return;
    error=result.error;uncertain=result.uncertain;commandOffset=0;
    notice=result.accepted?`RSS requests accepted: ${result.accepted}.`:error?'':'No indexers have RSS enabled for this media type.';
    busy=false;await read();
  }
  async function mutate(action:'run'|'schedule'|'cancel',id?:string){
    if(busy||loadingProviders||!ready||uncertain||(!target&&action!=='cancel'))return;
    busy=true;clearTimeout(timer);error='';notice='';
    const v=version;
    const result=action==='run'?await createRssCommand({target:target!,priority:'normal'}):action==='schedule'?await saveRssSchedule({target:target!,interval_seconds:interval,enabled,revision:schedules.find(s=>s.target.media_type===domain&&s.target.indexer_id===target!.indexer_id&&(clientId?s.target.selection_kind==='explicit'&&s.target.client_id===clientId:s.target.selection_kind==='default'))?.revision}):await cancelRssCommand(id!);
    if(!alive||v!==version)return;
    if(result.ok)notice=action==='run'?'RSS run requested.':action==='schedule'?'RSS schedule saved.':'Undispatched work cancelled. Outstanding submissions still reconcile.';
    else{error=result.error;uncertain=!result.status||result.status>=500;if(uncertain){commandOffset=0;error+=' The request may have committed. Check RSS status before another action. It will not be retried automatically.';}}
    busy=false;await read();
  }
  onMount(()=>{alive=true;void loadProviders();void read();const visibility=()=>{clearTimeout(timer);if(!document.hidden)void read();};document.addEventListener('visibilitychange',visibility);return()=>{alive=false;++version;clearTimeout(timer);document.removeEventListener('visibilitychange',visibility);};});
</script>
<section class="rss-panel" aria-label="RSS automation">
  <h1>RSS automation</h1><p>RSS can choose a download client for each matching release, or use a client you explicitly select. Titles need a quality profile. Release delays are optional: <a href="#/settings/profiles">Settings → Profiles → Delay profiles</a>.</p>
  <button onclick={()=>openDelay(domain)}>Configure {domain==='tv'?'TV':'movie'} delay profiles</button>
  <label>RSS media<select bind:value={domain} disabled={busy} onchange={scope}><option value="tv">TV</option><option value="movies">Movies</option></select></label>
  <button disabled={busy||loadingProviders||!ready||uncertain} onclick={runAll}>Run RSS for all enabled indexers</button>
  <p>Uses each indexer’s default client selection for the selected media type.</p>
  <form onsubmit={e=>{e.preventDefault();void mutate('run');}}>
    <label>RSS indexer<select bind:value={indexerId} disabled={busy||loadingProviders} onchange={chooseIndexer}><option value="">Choose an indexer</option>{#if indexer&&!providers?.items.some(p=>p.id===indexer!.id)}<option value={indexer.id}>{indexer.name}</option>{/if}{#each providers?.items.filter(p=>eligible(p,'indexer'))??[] as p(p.id)}<option value={p.id}>{p.name} · revision {p.revision}</option>{/each}</select></label>
    <label>RSS download client<select bind:value={clientId} disabled={busy||loadingProviders} onchange={()=>client=providers?.items.find(p=>p.id===clientId)??null}><option value="">Default — choose for each matching release</option>{#if clientId&&!client}<option value={clientId}>Unavailable selected client {clientId}</option>{/if}{#if client&&!providers?.items.some(p=>p.id===client!.id&&eligibleDownloadClient(p,domain,indexer))}<option value={client.id}>{client.name}</option>{/if}{#each providers?.items.filter(p=>eligible(p,'client')&&eligibleDownloadClient(p,domain,indexer))??[] as p(p.id)}<option value={p.id}>{p.name} · revision {p.revision}</option>{/each}</select></label>
    {#if providers}<div class="actions"><button type="button" disabled={busy||loadingProviders||providers.offset===0} onclick={()=>loadProviders(Math.max(0,providers!.offset-25))}>Previous RSS providers</button><button type="button" disabled={busy||loadingProviders||providers.offset+providers.limit>=providers.total} onclick={()=>loadProviders(providers!.offset+providers!.limit)}>Next RSS providers</button><button type="button" disabled={busy||loadingProviders} onclick={()=>loadProviders(providers!.offset)}>Reload RSS providers</button></div>{/if}
    {#if boundClientId}<p>Default selection uses this indexer’s {domain} client preference: {boundClientId}. Selecting a client above overrides that preference.</p>{/if}
    {#if clientId&&!client}<p role="alert">The explicitly selected client is unavailable for {domain}. Reload providers or choose another client.</p>{/if}
    {#if indexerScope(indexer,domain)?.enable_rss===false}<p role="alert">RSS is disabled for this indexer’s {domain} scope.</p>{/if}
    <button disabled={busy||loadingProviders||!ready||uncertain||!target}>Run RSS now</button>
  </form>
  <form onsubmit={e=>{e.preventDefault();void mutate('schedule');}}><label>RSS interval (seconds)<input type="number" min="600" max="86400" step="1" required bind:value={interval}/></label><label>RSS scheduling<select bind:value={enabled}><option value={false}>Disabled</option><option value={true}>Enabled</option></select></label><button disabled={busy||loadingProviders||!ready||uncertain||!target}>Save RSS schedule</button></form>
  <button disabled={busy} onclick={()=>read(true)}>Check RSS status</button>
  {#if busy}<p role="status">Checking RSS…</p>{/if}{#if error}<p role="alert" class="error">{error}</p>{/if}{#if notice}<p role="status">{notice}</p>{/if}
  <h2>Schedules</h2><ul>{#each schedules.filter(s=>s.target.media_type===domain) as s(s.id)}<li>{s.enabled?'Enabled':'Disabled'} · every {s.interval_seconds}s · indexer {s.target.indexer_id} → {s.target.selection_kind==='default'?'Default client selection':`Client ${s.target.client_id} (${s.target.selection_kind==='legacy_fixed'?'saved fixed selection':'explicit choice'})`} · {s.error_code??'No recorded error'}</li>{:else}<li>No schedules for this media type.</li>{/each}</ul>
  <h2>RSS commands</h2><p>Succeeded means the feed and decision pass ended. Check release receipts for later delays, failures and submission outcomes.</p>{#if commands}<p>{commands.total} commands for {domain}.</p><ul>{#each commands.items as c(c.id)}<li><strong>{c.status}</strong> · {c.id}<p>Fetched {c.fetched}, evaluated {c.evaluated}, rejected {c.rejected}, pending {c.pending}, observed {c.observed}, uncertain {c.uncertain}. {c.error_code??''}</p>{#if active(c)}<button disabled={busy||uncertain||!ready} onclick={()=>mutate('cancel',c.id)}>Cancel RSS {c.id}</button>{/if}</li>{/each}</ul><div class="actions"><button disabled={busy||commandOffset===0} onclick={()=>{commandOffset=Math.max(0,commandOffset-25);void read();}}>Previous RSS commands</button><button disabled={busy||commandOffset+25>=commands.total} onclick={()=>{commandOffset+=25;void read();}}>Next RSS commands</button></div>{/if}
  <h2>Release receipts</h2><p>Needs attention means submission could not be confirmed. It will not be submitted again automatically. Observed means present in the client; client options, download completion and import are not confirmed.</p>
  {#if candidates}<p>{candidates.total} receipts for {domain}.</p><ul>{#each candidates.items as c(c.id)}
    {@const codes = c.error_code ? [...new Set([...c.reasons,c.error_code])] : c.reasons}
    <li>
      <strong>{c.title}</strong> · {c.status}
      <p>{c.origin.kind==='search'?`${c.origin.mode} search · ${c.origin.command_id}`:'RSS feed'}</p>
      <p>{c.target?targetLabel(c.target,c.target_name):'No target recorded'} · {c.id}</p>
      {#if codes.length}
        <p>{codes.map(releaseReason).join('. ')}.</p>
        <details><summary>Decision codes</summary><code>{codes.join(', ')}</code></details>
      {/if}
      {#if c.status!=='rejected'&&c.status!=='cancelled'}
        {#if c.source.client_id}<p>Selected client {c.source.client_id}</p>
        {:else if c.status==='pending'}<p>Awaiting an eligible download client</p>{/if}
        {#if c.not_before}<p>Next check {formatSeconds(c.not_before)}</p>{/if}
      {/if}
      {#if c.client_attempts.length}<ol aria-label={`Client attempts for ${c.id}`}>{#each c.client_attempts as attempt(attempt.ordinal)}<li>Client {attempt.client_id}: {clientAttemptLabel(attempt.state)} · Round {attempt.selection_round}{attempt.error_code?` · ${attempt.error_code}`:''}</li>{/each}</ol>{/if}
    </li>
  {/each}</ul><div class="actions"><button disabled={busy||candidateOffset===0} onclick={()=>{candidateOffset=Math.max(0,candidateOffset-25);void read();}}>Previous RSS receipts</button><button disabled={busy||candidateOffset+25>=candidates.total} onclick={()=>{candidateOffset+=25;void read();}}>Next RSS receipts</button></div>{/if}
</section>
<style>.rss-panel{background:white;border:1px solid #cbd5de;padding:1.5rem}li{padding:.6rem 0;overflow-wrap:anywhere}ul{padding-left:1.25rem}.actions{margin:.75rem 0}</style>
