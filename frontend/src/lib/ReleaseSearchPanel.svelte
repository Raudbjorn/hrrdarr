<script lang="ts">
  import { useTranslation } from './i18n';
  import { formatInstant, formatSeconds } from './instant';
  import { onMount } from 'svelte';
  import SearchGrabPanel from './SearchGrabPanel.svelte';
  import type { ApiPage, EvaluatedRelease, Provider, MediaTarget, ReleaseTarget, IndexerContinuation, MediaDomain } from './api.generated';
  import RankedReleases from './RankedReleases.svelte';
  import {interactiveIndexers} from './interactive-indexers';
  import { listCustomFormats, listProviders, searchReleases } from './api';
  import { formatBytes } from './backup-view';
  import { eligibleInteractiveIndexer, isIndexer } from './provider-draft';
  import { releaseReason } from './release-reasons';
  import { hashFor, receiptHash } from './routes';

  const tr = useTranslation();
  let {target,label,onsettings,season}: {target:MediaTarget;label:string;onsettings:(domain:MediaDomain)=>void;season?:number} = $props();
  const domain = $derived(target.media_type === 'episode' ? 'tv' : 'movies');
  let providers: ApiPage<Provider> | null = $state(null), chosen: Provider | null = $state(null);
  let result = $state<(EvaluatedRelease & {indexer:string})[]|null>(null);
  let all=$state(false), formats=$state(new Map<number,string>()), formatError=$state('');
  let next=$state<{provider:Provider,query:IndexerContinuation|null}[]>([]);
  let busy = $state(false), loading = $state(false), error = $state('');
  let alive = true;
  const eligible = (provider:Provider) => eligibleInteractiveIndexer(provider,domain);
  const indexers = $derived.by(() => providers?.items.filter(isIndexer) ?? []);
  const available = $derived(indexers.filter(eligible));
  async function loadProviders(offset=0, reload=false) {
    if(loading || busy)return;
    loading=true; error='';
    const response=await listProviders(offset,target);
    if(!alive)return;
    if(response.ok) {
      providers=response.data;
      if(chosen) {
        const current=providers.items.find(item=>item.id===chosen?.id);
        if((current || reload) && (!current || !eligible(current) || current.revision!==chosen.revision)) {
          chosen=null; result=null; error ||= 'The selected indexer changed. Choose an eligible indexer again.';
        }
      }
    }else error=response.error;
    loading=false;
  }
  function age(published:string) {
    const minutes=Math.floor((Date.now()-Date.parse(published))/60000);
    if(!Number.isFinite(minutes))return 'Publication date unknown';
    if(minutes<0)return `Published ${formatInstant(published)}`;
    if(minutes<60)return `${minutes} min ago`;
    if(minutes<1440)return `${Math.floor(minutes/60)} h ago`;
    return `${Math.floor(minutes/1440)} d ago`;
  }
  function matched(found:ReleaseTarget|null) {
    if(!found)return 'no library target';
    if(found.media_type==='movies')return target.media_type==='movie'&&target.id===found.movie_id?label:`a different movie (ID ${found.movie_id})`;
    if(target.media_type!=='episode'||!found.episode_ids.includes(target.id))return `different episodes (IDs ${found.episode_ids.join(', ')})`;
    return found.episode_ids.length===1?label:`${label}, in a pack of ${found.episode_ids.length} episodes`;
  }
  function choose(id:string) { all=id==='all';chosen=available.find(provider=>provider.id===id)??null;result=null; }
  async function search(more=false) {
    if((!chosen&&!all)||busy||loading)return;
    busy=true;error='';
    if(!more){
      result=null;
      const sources=chosen?{ok:true as const,items:[chosen]}:await interactiveIndexers(target,()=>alive);
      if(!alive)return;
      if(!sources.ok||!sources.items.length){
        error=sources.ok?'No eligible interactive indexers.':sources.error;busy=false;return;
      }
      next=sources.items.map(provider=>({provider,query:null}));
    }
    const items=[];
    const remaining=[];
    for(const {provider,query} of next){
      let cursor=query;
      // Match the command worker's ten-page fetch budget per indexer.
      for(let page=0;page<10;page++){
        const response=await searchReleases({provider_id:provider.id,provider_revision:provider.revision,target,offset:cursor?.offset??0,query_index:cursor?.query_index??0,limit:25});
        if(!alive)return;
        if(!response.ok){error+=provider.name+' — '+response.error+' ';break;}
        items.push(...response.data.items.map(item=>({...item,indexer:provider.name})));
        cursor=response.data.next_query;
        if(!cursor)break;
        if(page===9)remaining.push({provider,query:cursor});
      }
    }
    next=remaining;result=items;busy=false;
  }
  onMount(()=>{
    alive=true;
    if(season===undefined)void loadProviders();
    void listCustomFormats(domain).then(response=>{
      if(!alive)return;
      if(response.ok)formats=new Map(response.data.map(f=>[f.id,f.name]));
      else formatError=response.error;
    });
    return()=>{alive=false;};
  });
</script>
{#snippet releaseSummary(item:EvaluatedRelease, indexer:string)}
  {@const decision=item.decision}
  {@const release=item.metadata}
  <strong>{release.title??'Untitled release'}</strong>
  <p class="facts">{indexer} · {decision.parsed?.quality_name??(decision.quality_id===null?tr('Quality unknown'):`Quality ${decision.quality_id}`)}
    {#if decision.custom_formats} {tr("· Score")} {decision.custom_formats.score}
      {#each decision.custom_formats.format_ids as id}<span class="format">{formats.get(id)??`Format #${id}`}</span>{/each}{/if}
    · {age(release.published_at)}{#if release.size_bytes!==null} · {formatBytes(release.size_bytes)}{/if}
    {#if release.seeders!==null} · {release.seeders} seeders{/if}{#if release.leechers!==null} · {release.leechers} {tr("leechers")}{/if}{#if release.peers!==null} · {release.peers} {tr("peers")}{/if}
  </p>
  {#if decision.reasons.length}
    <p>{decision.disposition==='reject'?tr('Rejected'):decision.disposition==='delay'?tr('Delayed'):tr('Eligible')}: {decision.reasons.map(releaseReason).join('; ')}.</p>
    <details><summary>{tr("Decision codes ·")} {decision.disposition}: {decision.reasons.join(', ')}</summary>
      <p>Indexer categories: {release.categories.join(', ')||tr('Not supplied')}{tr(". Quality ID:")} {decision.quality_id??tr('Unknown')}.</p>
    </details>
  {:else}<p>{decision.disposition==='accept'?tr('Eligible for this target.'):decision.disposition==='reject'?tr('Rejected.'):tr('Delayed.')}</p>{/if}
  {#if decision.held_by}<p>{tr("Held by")} <a href={receiptHash(decision.held_by.receipt_id)}>{decision.held_by.title}</a>.</p>{/if}
  {#if decision.not_before}<p>{tr("Eligible after")} {formatSeconds(decision.not_before)}</p>{/if}
{/snippet}
<section aria-label={tr("Release search")} class="release-search">
  <h2>{tr("Release search")}</h2>
  <p>Direct searches for {label} bypass background availability and delay rules.</p>
  {#if formatError}<p role="alert">{tr("Format names unavailable.")} {formatError}</p>{/if}
  {#if season===undefined}
  <h3>{tr("Review only")}</h3>
  <p>Use Find releases to review matches without sending anything to a download client. To choose a download, use Search and download below.</p>
  <label>{tr("Search indexer")}<select value={all?'all':chosen?.id??''} disabled={busy||loading} onchange={(event)=>choose(event.currentTarget.value)}>
    <option value="">{tr("Choose an indexer")}</option><option value="all">{tr("All indexers")}</option>
    {#if chosen&&!available.some(p=>p.id===chosen!.id)}<option value={chosen.id}>{chosen.name} {tr("· revision")} {chosen.revision}</option>{/if}
    {#each available as provider (provider.id)}<option value={provider.id}>{provider.name} {tr("· revision")} {provider.revision}</option>{/each}
  </select></label>
  {#if loading}<p role="status">{tr("Loading indexers…")}</p>
  {:else if providers&&!available.length&&!chosen}
    <p>{!providers.total?tr('No providers configured.'):!indexers.length?tr('No indexers on this page.'):!indexers.some(p=>p.enabled)?tr('Indexers on this page are disabled.'):!indexers.some(p=>p.enabled&&p.settings[domain])?`No enabled indexer on this page covers ${domain}.`:tr('Interactive search is disabled for these indexers.')} <a href={hashFor('providers')}>{tr("Manage providers")}</a></p>
  {/if}
  <div class="actions">
    {#if providers && providers.total>providers.limit}
      <button disabled={loading||busy||providers.offset===0} onclick={()=>loadProviders(Math.max(0,providers!.offset-providers!.limit))}>{tr("Previous search providers")}</button>
      <button disabled={loading||busy||providers.offset+providers.limit>=providers.total} onclick={()=>loadProviders(providers!.offset+providers!.limit)}>{tr("Next search providers")}</button>
    {/if}
    <button disabled={loading||busy} onclick={()=>loadProviders(providers?.offset??0,true)}>{tr("Reload search providers")}</button>
  </div>
  <button disabled={(!chosen&&!all)||busy||loading} onclick={()=>search()}>{tr("Find releases")}</button>
  {#if busy}<p role="status">{tr("Searching releases…")}</p>{/if}{#if error}<p role="alert" class="error">{tr(error)}</p>{/if}
  {#if result}
    <p role="status">{result.length?`${result.length} releases on this page.`:tr('No matching releases on this page.')}</p>
    <RankedReleases items={result}>{#snippet children(item)}
      {@render releaseSummary(item,item.indexer)}
      <p>{tr("Matched")} {matched(item.decision.target)}</p>
    {/snippet}</RankedReleases>
    {#if next.length}<button disabled={busy||loading} onclick={()=>search(true)}>{tr("Next release results")}</button>{/if}
  {/if}
  <button onclick={()=>onsettings(domain)}>{tr("Open background delay settings")}</button>
  {/if}
  <SearchGrabPanel {target} {season} {releaseSummary}/>
</section>
<style>
  .format{display:inline-block;margin-left:.4em;padding:0 .35em;border:1px solid currentColor;border-radius:.3em}
  .release-search{border-top:2px solid #245ba8;margin-top:1.5rem;padding-top:1rem;overflow-wrap:anywhere}
  .actions{margin:.8rem 0}
  select,label{min-width:0;max-width:100%}summary{cursor:pointer}.facts,summary{color:var(--muted, #435c72);font-variant-numeric:tabular-nums}
</style>
