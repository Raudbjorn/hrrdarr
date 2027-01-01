<script module lang="ts">
  import { formatSeconds } from './instant';
  import type { SearchCommandInput } from './api.generated';
  // A keyed panel can unmount while a write is in flight. Keep only its readback identity
  // and, for creation, the original idempotent request. Never persist provider credentials.
  const unresolved = new Map<string, {id:string; input:SearchCommandInput|null; writing:boolean}>();
</script>
<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount, type Snippet } from 'svelte';
  import RankedReleases from './RankedReleases.svelte';
  import GrabOverrideForm from './GrabOverrideForm.svelte';
  import {interactiveIndexers} from './interactive-indexers';
  import {clientAttemptLabel,eligibleDownloadClient,indexerScope,isIndexer} from './provider-draft';
  import type { ApiPage, EvaluatedRelease, MediaTarget, Provider, SearchCommand, SearchMode, SearchResult } from './api.generated';
  import { getProvider, listProviders, listSearchCommands, getSearchCommand, deleteSearchCommand, createSearchCommand, cancelSearchCommand, listSearchResults, grabSearchResult, type SearchGrabInput } from './api';
  import { hashFor, libraryHash, receiptHash } from './routes';
  import { isActiveSearch as active } from './search-activity';
  import { providerLabel } from './target-label';
  import { eventReason } from './release-reasons';
  import { unresolvedWrites } from './unresolved-writes';

  const tr = useTranslation();
  let { target, season, initialSearch, releaseSummary }: {initialSearch?:SearchMode;target:MediaTarget;season?:number;releaseSummary:Snippet<[EvaluatedRelease]>} = $props();
  const key=$derived(`${target.media_type}:${target.id}:${season??''}`);
  const bannerKey=$derived(`search:${key}`);
  const domain=$derived(target.media_type==='episode'?'tv':'movies');
  const currentRouteHash=()=>typeof location!=='undefined'&&location.hash.startsWith('#/')?location.hash:libraryHash(domain);
  let providers:ApiPage<Provider>|null=$state(null), indexer:Provider|null=$state(null), client:Provider|null=$state(null);
  let indexerId=$state(''), clientId=$state(''), providerBusy=$state(false), providerError=$state('');
  let commands:ApiPage<SearchCommand>|null=$state(null), selected:SearchCommand|null=$state(null), results:(SearchResult & {indexer:string,command:SearchCommand})[]|null=$state(null);
  let overrideResultId=$state<string|null>(null);
  let batch=$state<string[]>([]), batchStatus=$state<string[]>([]), batchActive=$state(false);
  const all=$derived(indexerId==='all');
  let commandOffset=$state(0), reading=$state(false), saving=$state(false), uncertain=$state(false);
  let pending:SearchCommandInput|null=$state(null), retryMissing=$state(false), error=$state(''), notice=$state('');
  let alive=true, timer:ReturnType<typeof setTimeout>|undefined;
  const boundClientId=$derived(indexerScope(indexer,domain)?.download_client_id);
  // The client can be on another page of providers; its ID is then all this form knows.
  const boundClientName=$derived.by(()=>providers?.items.find(p=>p.id===boundClientId)?.name??boundClientId);
  const when=(seconds:number)=>formatSeconds(seconds);
  const selectionReady=$derived.by(()=>!!indexer?.enabled&&!!indexerScope(indexer,domain)&&(!clientId||eligibleDownloadClient(client,domain,indexer)));
  const eligible=(p:Provider)=>{
    const scope=indexerScope(p,domain);
    return p.enabled && isIndexer(p) && scope && (scope.enable_interactive_search!==false || scope.enable_automatic_search!==false);
  };
  const indexers=$derived.by(()=>providers?.items.filter(eligible)??[]);
  async function readOffers(first:SearchCommand,refresh:boolean){
    const items:(SearchResult & {indexer:string,command:SearchCommand})[]=[];
    const status=[];
    let running=false;
    for(const id of batch.includes(first.id)?batch:[first.id]){
      const detail=id===first.id?{ok:true as const,data:first}:await getSearchCommand(id);
      if(!alive)return false;
      if(!detail.ok){status.push(detail.error);continue;}
      const command=detail.data;
      if(command.id!==id||command.target.media_type!==target.media_type||command.target.id!==target.id||(command.season??undefined)!==season){
        error='Search target changed.';return false;
      }
      const indexer=providerLabel(command.indexer_name,'indexer');
      running ||= active(command);
      status.push(indexer+' — '+(command.error_code??command.status));
      if(!command.fetch_complete)continue;
      // Completed offers are immutable except for selection and expiry.
      const cached=results?.filter(item=>item.command_id===id);
      if(!refresh&&cached?.length===command.fetched&&cached.every(item=>item.expires_at*1000>Date.now())){
        items.push(...cached.map(item=>({...item,command})));continue;
      }
      for(let offset=0;offset<1000;){
        const offers=await listSearchResults(id,offset);
        if(!alive)return false;
        if(!offers.ok){error=offers.error;return false;}
        items.push(...offers.data.items.map(item=>({...item,indexer,command})));
        offset+=offers.data.limit;
        if(offset>=offers.data.total||!offers.data.limit)break;
      }
    }
    batchStatus=status;batchActive=running;results=items;return true;
  }
  function poll(){
    clearTimeout(timer);
    if(alive&&!document.hidden&&!uncertain&&!pending)timer=setTimeout(()=>void read(),5000);
  }
  async function loadProviders(offset=0,reload=false){
    if(providerBusy||saving)return;providerBusy=true;providerError='';
    const response=await listProviders(offset,target);if(!alive)return;
    if(response.ok){
      providers=response.data;
      for(const choice of [indexer,client]){
        if(!choice)continue;
        let current=providers.items.find(p=>p.id===choice.id);
        if(!current&&reload&&choice===client){
          const detail=await getProvider(choice.id);
          if(!alive)return;
          if(detail.ok)current=detail.data;else providerError=detail.error;
        }
        if((current||reload)&&(!current||current.revision!==choice.revision||!current.enabled||!current.settings[domain])){
          indexer=null;client=null;indexerId='';clientId='';
          providerError ||= 'The selected provider changed. Review the indexer and download client before searching.';
          break;
        }
      }
    }else providerError=response.error;
    providerBusy=false;
  }
  function chooseIndexer(){if(all){client=null;clientId="";}indexer=providers?.items.find(p=>p.id===indexerId)??null;}
  async function read(reconcile=false){
    if(!alive||reading||saving||document.hidden||((uncertain||pending)&&!reconcile))return;
    const write=unresolved.get(key);
    if(write?.writing){notice='The previous action is still in progress. Check again when it finishes.';return;}
    reading=true;clearTimeout(timer);let ok=true;
    const page=await listSearchCommands(target,commandOffset);if(!alive)return;
    if(page.ok)commands=page.data;else{error=page.error;ok=false;}
    if(document.hidden){reading=false;return;}
    const id=write?.id??selected?.id??(page.ok?page.data.items[0]?.id:undefined);
    if(id){
      const detail=await getSearchCommand(id);if(!alive)return;
      if(detail.ok){
        const command=detail.data;
        if(command.id!==id || command.target.media_type!==target.media_type || command.target.id!==target.id || (command.season??undefined)!==season){
          reading=false;error='The returned search does not match this target. Check search status again.';return;
        }
        if(selected?.id!==id){results=null;}
        selected=command;retryMissing=false;
        if(document.hidden){reading=false;return;}
        if(!await readOffers(command,reconcile))ok=false;
      }else if(reconcile&&detail.status===404&&detail.code==='search_command_not_found'){
        if(pending){retryMissing=true;notice='No command was found. Retry the same saved request explicitly.';}
        else{selected=null;results=null;notice='The selected search is no longer retained.';}
      }else{error=detail.error;ok=false;}
    }
    reading=false;
    if(reconcile&&ok){
      uncertain=false;error='';
      if(!retryMissing){
        unresolved.delete(key);pending=null;
        unresolvedWrites.resolve(bannerKey);
        if(selected)notice='Search status checked. Review the recorded command and download before another action.';
      }
    }
    if(ok)poll();
  }
  async function start(mode:SearchMode,retry=false){
    if(reading||saving||uncertain||providerBusy)return;
    if(!retry&&(pending||(all?mode!=='interactive':!indexer||!selectionReady||indexerScope(indexer,domain)?.[mode==='interactive'?'enable_interactive_search':'enable_automatic_search']===false)))return;
    saving=true;clearTimeout(timer);error='';notice='';
    const sources=retry?{ok:true as const,items:[null]}:all?await interactiveIndexers(target,()=>alive):{ok:true as const,items:[indexer]};
    if(!alive)return;
    if(!sources.ok||!sources.items.length){
      error=sources.ok?'No eligible interactive indexers.':sources.error;saving=false;poll();return;
    }
    if(!retry){batch=[];batchStatus=[];results=null;selected=null;}
    for(const source of sources.items){
      if(source)pending={request_id:crypto.randomUUID(),mode,target,...(season===undefined?{}:{season}),indexer_id:source.id,indexer_revision:source.revision,client_selection:clientId?{kind:'explicit',provider_id:client!.id,provider_revision:client!.revision}:{kind:'default'},priority:'normal'};
      if(!pending)break;
      const write={id:pending.request_id,input:pending,writing:true};
      unresolved.set(key,write);
      const response=await createSearchCommand(pending);write.writing=false;if(!alive)return;
      retryMissing=false;
      if(response.ok){
        selected=response.data;batch.push(response.data.id);
        notice='Search accepted. This is not a download confirmation.';
      }else{
        error+=(source?.name??'Search')+' — '+(response.code==='unsupported_season_search'
          ? 'Season packs are unavailable for this numbering. Search by episode instead.'
          : response.error+' '+(response.code??''))+' ';
        uncertain=!response.status||response.status>=500||response.code==='command_conflict';
        if(uncertain){
          unresolvedWrites.record({
            key:bannerKey,
            requestId:pending.request_id,
            kind:'search',
            summary:`${mode==='interactive'?'Interactive':'Automatic'} search outcome unknown (${domain==='tv'?'TV':'Movies'}).`,
            routeHash:currentRouteHash(),
            onReconcile:()=>{if(alive)void read(true);},
          });
          break;
        }
      }
      pending=null;unresolved.delete(key);unresolvedWrites.resolve(bannerKey);
    }
    saving=false;
    if(!uncertain&&batch.length)await read();
    else poll();
  }
  async function act(action:'grab'|'cancel'|'delete',id:string,owner=selected,grabOverride?:SearchGrabInput){
    if(!owner||reading||saving||uncertain||pending)return;
    if(action==='delete'&&!confirm('Remove this search history and its unused offers?'))return;
    selected=owner;batch=[];batchStatus=[];results=null;overrideResultId=null;
    saving=true;clearTimeout(timer);error='';notice='';
    const write={id:selected.id,input:null,writing:true};
    unresolved.set(key,write);
    const response=action==='grab'?await grabSearchResult(id,grabOverride):action==='delete'?await deleteSearchCommand(id):await cancelSearchCommand(id);
    write.writing=false;if(!alive)return;saving=false;
    if(response.ok){
      unresolved.delete(key);unresolvedWrites.resolve(bannerKey);
      if(action==='delete'){selected=null;results=null;}
      if(selected&&response.data&&'origin' in response.data){
        selected.selected_candidate_id=response.data.id;selected.selected_candidate_status=response.data.status;
      }
      notice=action==='grab'?'Download selection recorded. Check the receipt for submission and import progress.':action==='delete'?'Unused search history removed.':'Search cancellation recorded.';
      await read();
    }else{
      error=`${response.error}${response.code?` (${response.code})`:''}`;uncertain=true;
      unresolvedWrites.record({
        key:bannerKey,
        requestId:selected.id,
        kind:action==='grab'?'grab':'search',
        summary:action==='grab'?'Release grab outcome unknown.':action==='delete'?'Search history removal outcome unknown.':'Search cancellation outcome unknown.',
        routeHash:currentRouteHash(),
        onReconcile:()=>{if(alive)void read(true);},
      });
    }
  }
  async function selectCommand(command:SearchCommand){if(reading||saving||uncertain||pending)return;batch=[];batchStatus=[];selected=command;results=null;await read();}
  onMount(()=>{
    alive=true;
    const write=unresolved.get(key);
    if(write){
      pending=write.input;uncertain=true;
      unresolvedWrites.record({
        key:bannerKey,
        requestId:write.id,
        kind:write.input?'search':'grab',
        summary:write.input?'Search request outcome unknown.':'Release action outcome unknown.',
        routeHash:currentRouteHash(),
        onReconcile:()=>{if(alive)void read(true);},
      });
    }
    void Promise.all([loadProviders(),read()]).then(()=>{
      if(!initialSearch||!alive||document.hidden||write||error||providerError||!providers||!commands||commands.items.some(active))return;
      if(initialSearch==='interactive'){
        indexerId='all';
      }else{
        // Never fan automatic downloads out to competing independent commands.
        const choices=indexers.filter(provider=>indexerScope(provider,domain)?.enable_automatic_search!==false);
        if(providers.total>providers.items.length||choices.length!==1){
          notice='Choose one automatic search indexer to download the best match.';
          return;
        }
        indexerId=choices[0].id;
      }
      chooseIndexer();
      void start(initialSearch);
    });
    const visible=()=>{clearTimeout(timer);if(!document.hidden)void read();};document.addEventListener('visibilitychange',visible);
    return()=>{alive=false;clearTimeout(timer);document.removeEventListener('visibilitychange',visible);};
  });
</script>
<section aria-label={tr("Search and download")} class="grab-search">
  <h3>{tr("Search and download")}</h3>
  {#if season!==undefined}
    <p>Search for season packs, then choose a release to send to your download client. No download starts until you choose one.</p>
  {:else}
    <p><strong>{tr("Manual selection:")}</strong> {tr("search first, then choose a release to send to the client.")} <strong>{tr("Automatic:")}</strong> {tr("send the best eligible match using this title’s quality profile.")}</p>
  {/if}
  {#if providerError}<p role="alert">{providerError}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if uncertain}<p role="alert">{tr("The request may have committed. Check search status before another action.")}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if reading||saving}<p role="status">{saving?tr('Saving search action…'):tr('Reading search status…')}</p>{/if}
  <button disabled={reading||saving} onclick={()=>read(true)}>{tr("Check search status")}</button>
  <fieldset disabled={providerBusy||reading||saving||uncertain||pending!==null}>
    <legend>{tr("Search providers")}</legend>
    <label>{tr("Download search indexer")}<select bind:value={indexerId} onchange={chooseIndexer}><option value="">{tr("Choose an indexer")}</option><option value="all">{tr("All indexers")}</option>{#if indexer&&!providers?.items.some(p=>p.id===indexer!.id)}<option value={indexer.id}>{indexer.name}</option>{/if}{#each indexers as provider (provider.id)}<option value={provider.id}>{provider.name}</option>{/each}</select></label>
    {#if providers&&!indexer&&!indexers.length}<p>{tr("No eligible")} {domain} {tr("search indexers on this page.")} <a href={hashFor('providers')}>{tr("Manage providers")}</a></p>{/if}
    {#if all}<p>{tr("Each indexer uses its default client. Choose one indexer for automatic download.")}</p>{/if}
    <label>{tr("Search download client")}<select disabled={all} bind:value={clientId} onchange={()=>{client=providers?.items.find(p=>p.id===clientId)??null;}}><option value="">{tr("Default — choose from eligible clients")}</option>{#if client&&!providers?.items.some(p=>p.id===client!.id&&eligibleDownloadClient(p,domain,indexer))}<option value={client.id}>{client.name}</option>{/if}{#each providers?.items.filter(p=>eligibleDownloadClient(p,domain,indexer))??[] as provider (provider.id)}<option value={provider.id}>{provider.name}</option>{/each}</select></label>
    {#if client&&!eligibleDownloadClient(client,domain,indexer)}<p role="alert">{tr("The chosen client does not match this indexer. Choose a compatible client or use the default.")}</p>{/if}
    <div class="actions">
      {#if providers&&providers.total>providers.limit}
        <button disabled={providers.offset===0} onclick={()=>loadProviders(Math.max(0,providers!.offset-providers!.limit))}>{tr("Previous download search providers")}</button>
        <button disabled={providers.offset+providers.limit>=providers.total} onclick={()=>loadProviders(providers!.offset+providers!.limit)}>Next download search providers</button>
      {/if}
      <button onclick={()=>loadProviders(providers?.offset??0,true)}>{tr("Reload download search providers")}</button>
    </div>
    {#if boundClientId}<p>{tr("Default selection uses this indexer’s")} {domain} {tr("client preference:")} {boundClientName}{tr(". Selecting a client above overrides that preference.")}</p>{/if}
    {#if indexerScope(indexer,domain)?.enable_interactive_search===false}<p>{tr("Interactive search is disabled for this indexer’s")} {domain} {tr("scope.")}</p>{/if}
    {#if indexerScope(indexer,domain)?.enable_automatic_search===false}<p>Automatic search is disabled for this indexer’s {domain} {tr("scope.")}</p>{/if}
    <button disabled={!all&&(!selectionReady||indexerScope(indexer,domain)?.enable_interactive_search===false)} onclick={()=>start('interactive')}>Search to choose a download</button>
    {#if season===undefined}
      <button disabled={!selectionReady||indexerScope(indexer,domain)?.enable_automatic_search===false} onclick={()=>start('automatic')}>{tr("Search and download best match")}</button>
    {/if}
  </fieldset>
  {#if pending}<p>{tr("Request")} {pending.request_id}</p>{#if retryMissing}<button disabled={reading||saving||uncertain} onclick={()=>start(pending!.mode,true)}>{tr("Retry same search request")}</button>{/if}{/if}
  <h4>Search history</h4>
  {#if commands}<ul>{#each commands.items.filter(c=>(c.season??undefined)===season) as command (command.id)}<li><button disabled={reading||saving||uncertain||pending!==null} onclick={()=>selectCommand(command)}>{command.mode} {tr("search ·")} {command.status} · {when(command.created_at)}</button><small>{command.id}</small></li>{:else}<li>{tr("No saved searches for this target on this page.")}</li>{/each}</ul>
    {#if commands.total>commands.limit||commandOffset>0}<div class="actions"><button disabled={reading||saving||uncertain||pending!==null||commandOffset===0} onclick={()=>{commandOffset=Math.max(0,commandOffset-25);void read();}}>{tr("Previous searches")}</button><button disabled={reading||saving||uncertain||pending!==null||commandOffset+commands.limit>=commands.total} onclick={()=>{commandOffset+=25;void read();}}>{tr("Next searches")}</button></div>{/if}
  {/if}
  {#if selected}
    <p>{tr("Selected search from")} {when(selected.created_at)}: {selected.status}. Attempts {selected.attempts}; {selected.fetched} {tr("releases fetched.")}<small>{selected.id}</small></p>
    {#if selected.error_code}<p role="alert">{selected.error_code}</p>{/if}
    {#if selected.selected_candidate_error_code||selected.selected_candidate_reasons.length}
      <p role="alert">
        {#if selected.selected_candidate_status==='rejected'}{tr("Download rejected.")}{/if}
        {selected.selected_candidate_error_code ? eventReason(selected.selected_candidate_error_code) : ''}
        {selected.selected_candidate_reasons.map(eventReason).join('. ')}
        {#if selected.selected_candidate_error_code==='preexisting_download'}{tr("Open the receipt to adopt it.")}{/if}
      </p>
    {/if}
    {#if selected.selected_candidate_id}
      <p role="status">{tr("Download:")} {selected.selected_candidate_status??tr('Awaiting status')}. <a href={receiptHash(selected.selected_candidate_id)}>{tr("View receipt")}</a></p>
    {/if}
    {#if selected.selected_client_id}<p>{tr("Selected client")} {providerLabel(selected.selected_client_name,'client')}</p>{/if}
    {#if selected.selected_client_attempts.length}<ol aria-label={tr("Selected download client attempts")}>{#each selected.selected_client_attempts as attempt(attempt.ordinal)}<li>{providerLabel(attempt.client_name,'client')}: {clientAttemptLabel(attempt.state)} · Round {attempt.selection_round}{attempt.error_code?` · ${attempt.error_code}`:''}</li>{/each}</ol>{/if}
    {#if active(selected)}<button disabled={reading||saving||uncertain||pending!==null} onclick={()=>act('cancel',selected!.id)}>{tr("Cancel selected search")}</button>{/if}
    {#if !active(selected)&&!selected.selected_candidate_id}<button disabled={reading||saving||uncertain||pending!==null} onclick={()=>act('delete',selected!.id)}>{tr("Remove unused search history")}</button>{/if}
    {#if batch.length>1}<p role="status">{batchStatus.join(' · ')}</p>{/if}
    {#if results}
      <RankedReleases items={results}>{#snippet children(result)}
      {@render releaseSummary(result)}
      {#if result.selected_candidate_id}<p>{tr("Selected for download.")}</p>{:else}<p>{tr("Offer expires")} {formatSeconds(result.expires_at)}.</p>{/if}
      {#if result.command.mode==='interactive'&&result.command.status==='succeeded'}
        {@const grabDisabled = reading||saving||uncertain||pending!==null||result.command.selected_candidate_id!==null||result.expires_at*1000<=Date.now()}
        <div class="actions">
          {#if result.decision.disposition==='accept'}
            <button disabled={grabDisabled} onclick={()=>act('grab',result.id,result.command)}>{tr("Download")} {result.metadata.title??'release'}</button>
          {:else}
            <button disabled={grabDisabled} onclick={()=>act('grab',result.id,result.command,{should_override:true})}>{tr("Download anyway")} {result.metadata.title??'release'}</button>
          {/if}
          {#if !result.selected_candidate_id}
            <button type="button" disabled={grabDisabled} aria-expanded={overrideResultId===result.id} onclick={()=>{overrideResultId=overrideResultId===result.id?null:result.id;}}>
              {overrideResultId===result.id?tr('Hide override'):tr('Override match')} for {result.metadata.title??'release'}
            </button>
          {/if}
        </div>
        {#if overrideResultId===result.id && !grabDisabled}
          <GrabOverrideForm {domain} defaultTarget={target} matchedTarget={result.decision.target} disabled={grabDisabled}
            onsubmit={overrideInput=>act('grab',result.id,result.command,result.decision.disposition==='accept'?overrideInput:{...overrideInput,should_override:true})}
            oncancel={()=>{overrideResultId=null;}} />
        {/if}
      {/if}
      {/snippet}</RankedReleases>
      {#if !results.length}<p>{!batchActive&&selected.fetch_complete?selected.fetched===0?tr('No releases found.'):tr('No retained offers. Unselected offers expire after 30 minutes.'):tr('Results appear after the complete search finishes.')}</p>{/if}
    {/if}
  {/if}
</section>
<style>
  .grab-search{border-top:1px solid #cbd5de;margin-top:1rem;padding-top:1rem}
  small{display:block;color:var(--muted, #485f72)}li,p,button{overflow-wrap:anywhere}fieldset{margin-top:1rem;min-width:0}label,select,button{min-width:0;max-width:100%}
  .actions{margin:.75rem 0}li{margin:.5rem 0}a{color:var(--link, #194a8e);text-underline-offset:.15em}
</style>
