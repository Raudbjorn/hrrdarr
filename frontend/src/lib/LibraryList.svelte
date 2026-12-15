<script lang="ts">
  import type {EpisodeMonitoringPreset, LibraryPage, LibraryPatch, MediaDomain} from './api.generated';
  import EpisodePreset from './EpisodePreset.svelte';
  import {hashFor} from './routes';

  let {domain,page,loading,locked:parentLocked,presetLocked,selected,onselect,onload,onmonitor,query=$bindable(),sort=$bindable(),descending=$bindable()}:{
    domain:MediaDomain;page:LibraryPage|null;loading:boolean;locked:boolean;presetLocked:boolean;selected:number|undefined;
    onselect:(id:number)=>void;onload:(offset:number)=>void;onmonitor:(ids:number[],patch:LibraryPatch)=>Promise<boolean>;
    query:string;sort:'title'|'year'|'added';descending:boolean;
  }=$props();
  let layout=$state<'table'|'posters'>('table');
  let checked=$state<number[]>([]);
  let search=$state('');
  const collection=$derived(domain==='tv'?'Series':'Movies');
  const ids=$derived(checked.filter(id=>page?.items.some(item=>item.id===id)));
  function load(offset=0) {checked=[];onload(offset);}
  let preset=$state<EpisodeMonitoringPreset | ''>('');
  let pending=$state(false);
  const locked=$derived(parentLocked||pending);
  async function monitor(patch:LibraryPatch){
    if(locked || !ids.length)return;
    pending=true;
    try {
      if(await onmonitor(ids,patch)){checked=[];preset='';}
    } finally {pending=false;}
  }
</script>

<aside aria-label="Library collection" aria-busy={loading}>
  <div class="row"><h2>{collection}</h2><button disabled={loading} onclick={()=>load(page?.offset??0)}>Refresh library</button></div>
  {#if loading}<p role="status">Loading library…</p>{/if}
  {#if page && (page.total || query)}
    <form class="row" role="search" onsubmit={e=>{e.preventDefault();query=search.trim();load();}}>
      <label>Filter titles<input type="search" maxlength="120" bind:value={search} /></label>
      <button disabled={loading}>Filter</button>
      {#if query}<button type="button" onclick={()=>{query=search='';load();}}>Clear filter</button>{/if}
    </form>
    <div class="row">
      <label>Sort by<select bind:value={sort} onchange={()=>queueMicrotask(()=>load())}><option value="title">Title</option><option value="year">Year</option><option value="added">Date added</option></select></label>
      <button aria-pressed={descending} onclick={()=>{descending=!descending;load();}}>Descending</button>
      <div class="actions" role="group" aria-label="Library view">
        <button aria-pressed={layout==='table'} onclick={()=>layout='table'}>Table</button>
        <button aria-pressed={layout==='posters'} onclick={()=>layout='posters'}>Posters</button>
      </div>
    </div>
    <p class="muted" aria-live="polite">{page.total} {query?'matches':'in library'}</p>
    {#if ids.length}
      <div class="actions" role="group" aria-label="Selected titles">
        <strong>{ids.length} selected</strong>
        <button disabled={locked} onclick={()=>monitor({monitored:true})}>Monitor selected</button>
        <button disabled={locked} onclick={()=>monitor({monitored:false})}>Unmonitor selected</button>
        {#if domain==='tv'}
          <EpisodePreset bind:value={preset} disabled={locked} />
          <button disabled={locked||presetLocked||!preset} onclick={()=>preset&&monitor({episode_monitor:preset})}>Apply episode monitoring</button>
          {#if presetLocked}<p>Finish editing or loading the current title before applying a preset.</p>{/if}
        {/if}
        <button disabled={locked} onclick={()=>checked=[]}>Clear selection</button>
      </div>
    {/if}
    <ul class:posters={layout==='posters'}>
      {#each page.items as item (`${item.media_type}:${item.id}`)}
        <li>
          <input type="checkbox" disabled={locked} value={item.id} bind:group={checked} aria-label={`Select ${item.title}`} />
          <button class="item" disabled={locked} aria-current={selected===item.id?'true':undefined} onclick={()=>onselect(item.id)}>
            {#if layout==='posters'}
              {#if item.poster?.startsWith('/api/v1/')}<img src={item.poster} loading="lazy" alt="" />
              {:else}<span aria-hidden="true" class="cover">{item.title.slice(0,2).toUpperCase()}</span>{/if}
            {/if}
            <span class="name">{item.title}<small>{item.year??'Year unknown'}</small></span>
            <span class="facts">{item.statistics.file_count} {item.statistics.file_count===1?'file':'files'}<small>{item.monitored?'Monitored':'Unmonitored'}</small></span>
          </button>
        </li>
      {/each}
    </ul>
    {#if page.total>page.limit}
      <div class="row"><button disabled={loading||!page.offset} onclick={()=>load(Math.max(0,page!.offset-page!.limit))}>Previous library page</button>
      <button disabled={loading||page.offset+page.limit>=page.total} onclick={()=>load(page!.offset+page!.limit)}>Next library page</button></div>
    {/if}
  {:else if page && !loading}
    <div class="empty">
      <h3>No {domain==='tv'?'series':'movies'} yet</h3>
      <p>Search the catalog for a title, or match folders you already have.</p>
      <div class="actions"><a href={`#/add/${domain}`}>{domain==='tv'?'Find a series':'Find a movie'}</a><a href={hashFor('import-existing')}>Import existing folders</a></div>
      <h3>Before the first download</h3>
      <ol>
        <li>Choose a {domain==='tv'?'TV':'movie'} root when adding a title.</li>
        <li>Assign a <a href={hashFor('profiles')}>quality profile</a> that accepts the releases you want.</li>
        <li>Test and enable a matching <a href={hashFor('providers')}>client and indexer</a> with the right category.</li>
      </ol>
    </div>
  {/if}
</aside>
<style>
  aside{container-type:inline-size;min-width:0;padding:1.25rem;border-inline-end:1px solid #d7e0e7}
  h2{margin:0;font-size:1.2rem} a{color:#164f95;text-underline-offset:.2em} .row{display:flex;flex-wrap:wrap;align-items:end;gap:.65rem;max-width:none}
  .row:first-child{align-items:center;justify-content:space-between} .row label{flex:1 1 9rem;min-width:0}
  .actions{align-items:center} button{font-size:.9rem} ul{list-style:none;padding:0;margin:1rem 0} li{min-width:0} ul li{display:flex;align-items:center;gap:.4rem;border-top:1px solid #d7e0e7;padding-block:.25rem}
  .item{display:flex;flex:1;align-items:center;justify-content:space-between;gap:.6rem;min-width:0;border:0;text-align:start;font-size:1rem;padding:.65rem}
  .name{font-weight:650;overflow-wrap:anywhere}.facts{text-align:end;font-size:.9rem}small{display:block;color:#4b6173;font-weight:400}
  .posters{display:grid;grid-template-columns:repeat(auto-fill,minmax(min(100%,9rem),1fr));gap:.75rem}
  .posters li{align-items:start;position:relative;border:none}.posters input{position:absolute;top:1rem;left:1rem}
  .posters .item{flex-direction:column;align-items:start;justify-content:start}.posters .facts{text-align:start}
  .cover,img{display:grid;place-items:center;aspect-ratio:2/3;width:100%;background:#e4edf5;color:#275475;font-size:2.25rem;font-weight:650;object-fit:cover}
  .empty{max-width:54ch;margin:2rem auto}.empty ol{padding-inline-start:1.25rem}.empty li{margin-block:.45rem}
  @container(max-width:24rem){.row button{font-size:.83rem}.item{flex-wrap:wrap}.facts{text-align:start}}
  @media(max-width:800px){aside{padding:1rem;border-inline-end:none;border-bottom:1px solid #d7e0e7}}
</style>
