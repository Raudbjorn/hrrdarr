<script lang="ts">
  import { onMount } from 'svelte';
  import SearchGrabPanel from './SearchGrabPanel.svelte';
  import type { ApiPage, EvaluatedRelease, Provider, MediaTarget, ReleaseSearchPage, ReleaseTarget, IndexerContinuation, MediaDomain } from './api.generated';
  import { getProvider, listProviders, searchReleases } from './api';
  import { formatBytes } from './backup-view';
  import { eligibleInteractiveIndexer, isIndexer } from './provider-draft';
  import { hashFor } from './routes';
  let {target,label,onsettings}: {target:MediaTarget;label:string;onsettings:(domain:MediaDomain)=>void} = $props();
  const domain = $derived(target.media_type === 'episode' ? 'tv' : 'movies');
  let providers: ApiPage<Provider> | null = $state(null), chosen: Provider | null = $state(null);
  let result: ReleaseSearchPage | null = $state(null), busy = $state(false), loading = $state(false), error = $state('');
  let alive = true;
  const eligible = (provider:Provider) => eligibleInteractiveIndexer(provider,domain);
  const indexers = $derived.by(() => providers?.items.filter(isIndexer) ?? []);
  const available = $derived(indexers.filter(eligible));
  async function loadProviders(offset=0, reload=false) {
    if(loading || busy)return;
    loading=true; error='';
    const response=await listProviders(offset);
    if(!alive)return;
    if(response.ok) {
      providers=response.data;
      if(chosen) {
        let current=providers.items.find(item=>item.id===chosen?.id);
        if(!current && reload) {
          const detail=await getProvider(chosen.id);
          if(!alive)return;
          if(detail.ok)current=detail.data;else error=detail.error;
        }
        if((current || reload) && (!current || !eligible(current) || current.revision!==chosen.revision)) {
          chosen=null; result=null; error ||= 'The selected indexer changed. Choose an eligible indexer again.';
        }
      }
    }else error=response.error;
    loading=false;
  }
  const reasonText:Record<string,string>={
    wrong_media_category:'The indexer category does not match this target',
    wrong_media_identifiers:'The release identifies a different title',
    quality_not_allowed:'The profile excludes this quality',
    quality_profile_unconfigured:'Choose a quality profile for this title',
    size_outside_profile:'The size is outside the profile limits',
    cutoff_met:'The existing file meets the cutoff',
    custom_format_minimum_score:'The custom format score is too low',
    not_quality_upgrade:'This release would not improve quality',
  };
  function age(published:string) {
    const minutes=Math.floor((Date.now()-Date.parse(published))/60000);
    if(!Number.isFinite(minutes))return 'Publication date unknown';
    if(minutes<0)return `Published ${new Date(published).toLocaleString()}`;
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
  function choose(id:string) { chosen=available.find(provider=>provider.id===id)??null;result=null; }
  async function search(next:IndexerContinuation|null=null) {
    if(!chosen||busy||loading)return;
    busy=true;error='';result=null;
    const response=await searchReleases({provider_id:chosen.id,provider_revision:chosen.revision,target,offset:next?.offset??0,query_index:next?.query_index??0,limit:25});
    if(!alive)return;
    busy=false;if(response.ok)result=response.data;else error=response.error;
  }
  onMount(()=>{alive=true;void loadProviders();return()=>{alive=false;};});
</script>
{#snippet releaseSummary(item:EvaluatedRelease, indexer:string)}
  {@const decision=item.decision}
  {@const release=item.metadata}
  <strong>{release.title??'Untitled release'}</strong>
  <p class="facts">{indexer} · {decision.parsed?.quality_name??(decision.quality_id===null?'Quality unknown':`Quality ${decision.quality_id}`)}
    {#if decision.custom_formats} · Score {decision.custom_formats.score}{/if}
    · {age(release.published_at)}{#if release.size_bytes!==null} · {formatBytes(release.size_bytes)}{/if}
    {#if release.seeders!==null} · {release.seeders} seeders{/if}{#if release.leechers!==null} · {release.leechers} leechers{/if}{#if release.peers!==null} · {release.peers} peers{/if}
  </p>
  {#if decision.reasons.length}
    <p>{decision.disposition==='reject'?'Rejected':decision.disposition==='delay'?'Delayed':'Eligible'}: {decision.reasons.map(code=>reasonText[code]??code.replaceAll('_',' ')).join('; ')}.</p>
    <details><summary>Decision codes · {decision.disposition}: {decision.reasons.join(', ')}</summary>
      <p>Indexer categories: {release.categories.join(', ')||'Not supplied'}. Quality ID: {decision.quality_id??'Unknown'}.</p>
    </details>
  {:else}<p>{decision.disposition==='accept'?'Eligible for this target.':decision.disposition==='reject'?'Rejected.':'Delayed.'}</p>{/if}
  {#if decision.not_before}<p>Eligible after {new Date(decision.not_before*1000).toLocaleString()}</p>{/if}
{/snippet}
<section aria-label="Release search" class="release-search">
  <h2>Release search</h2>
  <p>Direct searches for {label} bypass background availability and delay rules.</p>
  <h3>Review only</h3>
  <p>Use Find releases to review matches without sending anything to a download client. To choose a download, use Search and download below.</p>
  <label>Search indexer<select value={chosen?.id??''} disabled={busy||loading} onchange={(event)=>choose(event.currentTarget.value)}>
    <option value="">Choose an indexer</option>
    {#if chosen&&!available.some(p=>p.id===chosen!.id)}<option value={chosen.id}>{chosen.name} · revision {chosen.revision}</option>{/if}
    {#each available as provider (provider.id)}<option value={provider.id}>{provider.name} · revision {provider.revision}</option>{/each}
  </select></label>
  {#if loading}<p role="status">Loading indexers…</p>
  {:else if providers&&!available.length&&!chosen}
    <p>{!providers.total?'No providers configured.':!indexers.length?'No indexers on this page.':!indexers.some(p=>p.enabled)?'Indexers on this page are disabled.':!indexers.some(p=>p.enabled&&p.settings[domain])?`No enabled indexer on this page covers ${domain}.`:'Interactive search is disabled for these indexers.'} <a href={hashFor('providers')}>Manage providers</a></p>
  {/if}
  <div class="actions">
    {#if providers && providers.total>providers.limit}
      <button disabled={loading||busy||providers.offset===0} onclick={()=>loadProviders(Math.max(0,providers!.offset-providers!.limit))}>Previous search providers</button>
      <button disabled={loading||busy||providers.offset+providers.limit>=providers.total} onclick={()=>loadProviders(providers!.offset+providers!.limit)}>Next search providers</button>
    {/if}
    <button disabled={loading||busy} onclick={()=>loadProviders(providers?.offset??0,true)}>Reload search providers</button>
  </div>
  <button disabled={!chosen||busy||loading} onclick={()=>search()}>Find releases</button>
  {#if busy}<p role="status">Searching releases…</p>{/if}{#if error}<p role="alert" class="error">{error}</p>{/if}
  {#if result&&chosen}
    <p role="status">{result.items.length?`${result.items.length} releases on this page.`:'No matching releases on this page.'}</p>
    <ul>{#each result.items as item}<li>
      {@render releaseSummary(item,chosen.name)}
      <p>Matched {matched(item.decision.target)}</p>
    </li>{/each}</ul>
    {#if result.next_query}<button disabled={busy||loading} onclick={()=>search(result!.next_query)}>Next release results</button>{/if}
  {/if}
  <button onclick={()=>onsettings(domain)}>Open background delay settings</button>
  <SearchGrabPanel {target} {releaseSummary}/>
</section>
<style>
  .release-search{border-top:2px solid #245ba8;margin-top:1.5rem;padding-top:1rem;overflow-wrap:anywhere}
  ul{padding-left:1.25rem}li{border-bottom:1px solid #cbd5de;padding:.5rem 0}.actions{margin:.8rem 0}
  select,label{min-width:0;max-width:100%}summary{cursor:pointer}.facts,summary{color:var(--muted, #435c72);font-variant-numeric:tabular-nums}
</style>
