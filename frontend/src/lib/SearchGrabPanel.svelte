<script module lang="ts">
  import type { SearchCommandInput } from './api.generated';
  // A keyed panel can unmount while a write is in flight. Keep only its readback identity
  // and, for creation, the original idempotent request. Never persist provider credentials.
  const unresolved = new Map<string, {id:string; input:SearchCommandInput|null; writing:boolean}>();
</script>
<script lang="ts">
  import { onMount, type Snippet } from 'svelte';
  import {clientAttemptLabel,eligibleDownloadClient,indexerScope,isIndexer} from './provider-draft';
  import type { ApiPage, EvaluatedRelease, MediaTarget, Provider, SearchCommand, SearchMode, SearchResult } from './api.generated';
  import { getProvider, listProviders, listSearchCommands, getSearchCommand, deleteSearchCommand, createSearchCommand, cancelSearchCommand, listSearchResults, grabSearchResult } from './api';
  import { hashFor, receiptHash } from './routes';
  import { isActiveSearch as active } from './search-activity';
  import { providerLabel } from './target-label';
  let { target, releaseSummary }: {target:MediaTarget;releaseSummary:Snippet<[EvaluatedRelease,string]>} = $props();
  const key=$derived(`${target.media_type}:${target.id}`);
  const domain=$derived(target.media_type==='episode'?'tv':'movies');
  let providers:ApiPage<Provider>|null=$state(null), indexer:Provider|null=$state(null), client:Provider|null=$state(null);
  let indexerId=$state(''), clientId=$state(''), providerBusy=$state(false), providerError=$state('');
  let commands:ApiPage<SearchCommand>|null=$state(null), selected:SearchCommand|null=$state(null), results:ApiPage<SearchResult>|null=$state(null);
  let commandOffset=$state(0), resultOffset=$state(0), reading=$state(false), saving=$state(false), uncertain=$state(false);
  let pending:SearchCommandInput|null=$state(null), retryMissing=$state(false), error=$state(''), notice=$state('');
  let alive=true, timer:ReturnType<typeof setTimeout>|undefined;
  const boundClientId=$derived(indexerScope(indexer,domain)?.download_client_id);
  // The client can be on another page of providers; its ID is then all this form knows.
  const boundClientName=$derived.by(()=>providers?.items.find(p=>p.id===boundClientId)?.name??boundClientId);
  const when=(seconds:number)=>new Date(seconds*1000).toLocaleString();
  const selectionReady=$derived.by(()=>!!indexer?.enabled&&!!indexerScope(indexer,domain)&&(!clientId||eligibleDownloadClient(client,domain,indexer)));
  const eligible=(p:Provider)=>{
    const scope=indexerScope(p,domain);
    return p.enabled && isIndexer(p) && scope && (scope.enable_interactive_search!==false || scope.enable_automatic_search!==false);
  };
  const indexers=$derived.by(()=>providers?.items.filter(eligible)??[]);
  const selectedIndexer=$derived.by(()=>{
    const source=selected?.source;
    if(!source)return null;
    const match=(p:Provider)=>p.id===source.indexer_id && p.revision===source.indexer_revision;
    return indexer&&match(indexer)?indexer:providers?.items.find(match);
  });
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
  function chooseIndexer(){indexer=providers?.items.find(p=>p.id===indexerId)??null;}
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
        if(command.id!==id || command.target.media_type!==target.media_type || command.target.id!==target.id){
          reading=false;error='The returned search does not match this target. Check search status again.';return;
        }
        if(selected?.id!==id){resultOffset=0;results=null;}
        selected=command;retryMissing=false;
        if(document.hidden){reading=false;return;}
        const offers=await listSearchResults(id,resultOffset);if(!alive)return;
        if(offers.ok)results=offers.data;else{error=offers.error;ok=false;}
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
        if(selected)notice='Search status checked. Review the recorded command and download before another action.';
      }
    }
    if(ok)poll();
  }
  async function start(mode:SearchMode,retry=false){
    if(reading||saving||uncertain||providerBusy)return;
    if(!retry){
      if(!indexer||pending||!selectionReady||indexerScope(indexer,domain)?.[mode==='interactive'?'enable_interactive_search':'enable_automatic_search']===false)return;
      pending={request_id:crypto.randomUUID(),mode,target,indexer_id:indexer.id,indexer_revision:indexer.revision,client_selection:clientId?{kind:'explicit',provider_id:client!.id,provider_revision:client!.revision}:{kind:'default'},priority:'normal'};
    }
    if(!pending)return;
    saving=true;clearTimeout(timer);error='';notice='';
    const write={id:pending.request_id,input:pending,writing:true};
    unresolved.set(key,write);
    const response=await createSearchCommand(pending);write.writing=false;if(!alive)return;saving=false;
    if(response.ok){unresolved.delete(key);selected=response.data;results=null;resultOffset=0;pending=null;retryMissing=false;notice='Search accepted. This is not a download confirmation.';await read();}
    else{
      error=`${response.error}${response.code?` (${response.code})`:''}`;
      uncertain=!response.status||response.status>=500||response.code==='command_conflict';
      if(!uncertain){pending=null;unresolved.delete(key);}
      retryMissing=false;poll();
    }
  }
  async function act(action:'grab'|'cancel'|'delete',id:string){
    if(!selected||reading||saving||uncertain||pending)return;
    if(action==='delete'&&!confirm('Remove this search history and its unused offers?'))return;
    saving=true;clearTimeout(timer);error='';notice='';
    const write={id:selected.id,input:null,writing:true};
    unresolved.set(key,write);
    const response=action==='grab'?await grabSearchResult(id):action==='delete'?await deleteSearchCommand(id):await cancelSearchCommand(id);
    write.writing=false;if(!alive)return;saving=false;
    if(response.ok){
      unresolved.delete(key);
      if(action==='delete'){selected=null;results=null;}
      if(selected&&response.data&&'origin' in response.data){
        selected.selected_candidate_id=response.data.id;selected.selected_candidate_status=response.data.status;
      }
      notice=action==='grab'?'Download selection recorded. Check the receipt for submission and import progress.':action==='delete'?'Unused search history removed.':'Search cancellation recorded.';
      await read();
    }else{error=`${response.error}${response.code?` (${response.code})`:''}`;uncertain=true;}
  }
  async function selectCommand(command:SearchCommand){if(reading||saving||uncertain||pending)return;selected=command;results=null;resultOffset=0;await read();}
  onMount(()=>{
    alive=true;
    const write=unresolved.get(key);
    if(write){pending=write.input;uncertain=true;}
    void loadProviders();void read();
    const visible=()=>{clearTimeout(timer);if(!document.hidden)void read();};document.addEventListener('visibilitychange',visible);
    return()=>{alive=false;clearTimeout(timer);document.removeEventListener('visibilitychange',visible);};
  });
</script>
<section aria-label="Search and download" class="grab-search">
  <h3>Search and download</h3>
  <p><strong>Manual selection:</strong> search first, then choose a release to send to the client. <strong>Automatic:</strong> send the best eligible match using this title’s quality profile.</p>
  {#if providerError}<p role="alert">{providerError}</p>{/if}
  {#if error}<p role="alert">{error}</p>{/if}
  {#if uncertain}<p role="alert">The request may have committed. Check search status before another action.</p>{/if}
  {#if notice}<p role="status">{notice}</p>{/if}
  {#if reading||saving}<p role="status">{saving?'Saving search action…':'Reading search status…'}</p>{/if}
  <button disabled={reading||saving} onclick={()=>read(true)}>Check search status</button>
  <fieldset disabled={providerBusy||reading||saving||uncertain||pending!==null}>
    <legend>Search providers</legend>
    <label>Download search indexer<select bind:value={indexerId} onchange={chooseIndexer}><option value="">Choose an indexer</option>{#if indexer&&!providers?.items.some(p=>p.id===indexer!.id)}<option value={indexer.id}>{indexer.name}</option>{/if}{#each indexers as provider (provider.id)}<option value={provider.id}>{provider.name}</option>{/each}</select></label>
    {#if providers&&!indexer&&!indexers.length}<p>No eligible {domain} search indexers on this page. <a href={hashFor('providers')}>Manage providers</a></p>{/if}
    <label>Search download client<select bind:value={clientId} onchange={()=>{client=providers?.items.find(p=>p.id===clientId)??null;}}><option value="">Default — choose from eligible clients</option>{#if client&&!providers?.items.some(p=>p.id===client!.id&&eligibleDownloadClient(p,domain,indexer))}<option value={client.id}>{client.name}</option>{/if}{#each providers?.items.filter(p=>eligibleDownloadClient(p,domain,indexer))??[] as provider (provider.id)}<option value={provider.id}>{provider.name}</option>{/each}</select></label>
    {#if client&&!eligibleDownloadClient(client,domain,indexer)}<p role="alert">The chosen client does not match this indexer. Choose a compatible client or use the default.</p>{/if}
    <div class="actions">
      {#if providers&&providers.total>providers.limit}
        <button disabled={providers.offset===0} onclick={()=>loadProviders(Math.max(0,providers!.offset-providers!.limit))}>Previous download search providers</button>
        <button disabled={providers.offset+providers.limit>=providers.total} onclick={()=>loadProviders(providers!.offset+providers!.limit)}>Next download search providers</button>
      {/if}
      <button onclick={()=>loadProviders(providers?.offset??0,true)}>Reload download search providers</button>
    </div>
    {#if boundClientId}<p>Default selection uses this indexer’s {domain} client preference: {boundClientName}. Selecting a client above overrides that preference.</p>{/if}
    {#if indexerScope(indexer,domain)?.enable_interactive_search===false}<p>Interactive search is disabled for this indexer’s {domain} scope.</p>{/if}
    {#if indexerScope(indexer,domain)?.enable_automatic_search===false}<p>Automatic search is disabled for this indexer’s {domain} scope.</p>{/if}
    <button disabled={!selectionReady||indexerScope(indexer,domain)?.enable_interactive_search===false} onclick={()=>start('interactive')}>Search to choose a download</button>
    <button disabled={!selectionReady||indexerScope(indexer,domain)?.enable_automatic_search===false} onclick={()=>start('automatic')}>Search and download best match</button>
  </fieldset>
  {#if pending}<p>Request {pending.request_id}</p>{#if retryMissing}<button disabled={reading||saving||uncertain} onclick={()=>start(pending!.mode,true)}>Retry same search request</button>{/if}{/if}
  <h4>Search history</h4>
  {#if commands}<ul>{#each commands.items as command (command.id)}<li><button disabled={reading||saving||uncertain||pending!==null} onclick={()=>selectCommand(command)}>{command.mode} search · {command.status} · {when(command.created_at)}</button><small>{command.id}</small></li>{:else}<li>No saved searches for this target.</li>{/each}</ul>
    {#if commands.total>commands.limit||commandOffset>0}<div class="actions"><button disabled={reading||saving||uncertain||pending!==null||commandOffset===0} onclick={()=>{commandOffset=Math.max(0,commandOffset-25);void read();}}>Previous searches</button><button disabled={reading||saving||uncertain||pending!==null||commandOffset+commands.limit>=commands.total} onclick={()=>{commandOffset+=25;void read();}}>Next searches</button></div>{/if}
  {/if}
  {#if selected}
    <p>Selected search from {when(selected.created_at)}: {selected.status}. Attempts {selected.attempts}; {selected.fetched} releases fetched.<small>{selected.id}</small></p>
    {#if selected.error_code}<p role="alert">{selected.error_code}</p>{/if}
    {#if selected.selected_candidate_error_code||selected.selected_candidate_reasons.length}<p role="alert">{selected.selected_candidate_error_code??''} {selected.selected_candidate_reasons.join(', ')}</p>{/if}
    {#if selected.selected_candidate_id}
      <p role="status">Download: {selected.selected_candidate_status??'Awaiting status'}. <a href={receiptHash(selected.selected_candidate_id)}>View receipt</a></p>
    {/if}
    {#if selected.selected_client_id}<p>Selected client {providerLabel(selected.selected_client_name,'client')}</p>{/if}
    {#if selected.selected_client_attempts.length}<ol aria-label="Selected download client attempts">{#each selected.selected_client_attempts as attempt(attempt.ordinal)}<li>{providerLabel(attempt.client_name,'client')}: {clientAttemptLabel(attempt.state)} · Round {attempt.selection_round}{attempt.error_code?` · ${attempt.error_code}`:''}</li>{/each}</ol>{/if}
    {#if active(selected)}<button disabled={reading||saving||uncertain||pending!==null} onclick={()=>act('cancel',selected!.id)}>Cancel selected search</button>{/if}
    {#if !active(selected)&&!selected.selected_candidate_id}<button disabled={reading||saving||uncertain||pending!==null} onclick={()=>act('delete',selected!.id)}>Remove unused search history</button>{/if}
    {#if results}<ul>{#each results.items as result (result.id)}<li>
      {@render releaseSummary(result,selectedIndexer?.name??providerLabel(selected.indexer_name,'indexer'))}
      {#if result.selected_candidate_id}<p>Selected for download.</p>{:else}<p>Offer expires {new Date(result.expires_at*1000).toLocaleString()}.</p>{/if}
      {#if selected.mode==='interactive'&&selected.status==='succeeded'&&result.decision.disposition==='accept'}<button disabled={reading||saving||uncertain||pending!==null||selected.selected_candidate_id!==null||result.expires_at*1000<=Date.now()} onclick={()=>act('grab',result.id)}>Download {result.metadata.title??'release'}</button>{/if}
    </li>{:else}<li>{selected.fetch_complete?selected.fetched===0?'No releases found.':'No retained offers. Unselected offers expire after 30 minutes.':'Results appear after the complete search finishes.'}</li>{/each}</ul>
      {#if results.total>results.limit||resultOffset>0}<div class="actions"><button disabled={reading||saving||uncertain||resultOffset===0} onclick={()=>{resultOffset=Math.max(0,resultOffset-25);void read();}}>Previous download results</button><button disabled={reading||saving||uncertain||resultOffset+results.limit>=results.total} onclick={()=>{resultOffset+=25;void read();}}>Next download results</button></div>{/if}
    {/if}
  {/if}
</section>
<style>
  .grab-search{border-top:1px solid #cbd5de;margin-top:1rem;padding-top:1rem}
  small{display:block;color:var(--muted, #485f72)}li,p,button{overflow-wrap:anywhere}fieldset{margin-top:1rem;min-width:0}label,select,button{min-width:0;max-width:100%}
  .actions{margin:.75rem 0}li{margin:.5rem 0}a{color:var(--link, #194a8e);text-underline-offset:.15em}
</style>
