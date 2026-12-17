<script lang="ts">
  import type {EpisodeMonitoringPreset, LibraryItem, LibraryLayout, LibraryPage, LibrarySavedFilter, LibraryPatch, LibraryUpdate, MediaDomain} from './api.generated';
  import {fileBlob, installedFiles} from './api';
  import {formatBytes} from './backup-view';
  import LibraryBulkEditor from './LibraryBulkEditor.svelte';
  import SelectedSeasons from './SelectedSeasons.svelte';
  import LibraryFilters from '../features/library/LibraryFilters.svelte';
  import EpisodePreset from './EpisodePreset.svelte';
  import {hashFor} from './routes';

  let {domain,page,savedFilter,onfilter,loading,locked:parentLocked,presetLocked,ontags,onmove,selected,onselect,onload,onmonitor,onrefresh,refreshingTitles,query=$bindable(),sort=$bindable(),descending=$bindable(),layout=$bindable(),filters}:{
    domain:MediaDomain;page:LibraryPage|null;loading:boolean;locked:boolean;presetLocked:boolean;selected:number|undefined;
    onmove:(ids:number[])=>void;
    savedFilter:LibrarySavedFilter|null;onfilter:(value:LibrarySavedFilter|null)=>void;
    ontags:(ids:number[])=>void;
    onrefresh:(ids:number[])=>Promise<void>;refreshingTitles:boolean;
    onselect:(id:number)=>void;onload:(offset:number)=>void;onmonitor:(ids:number[],patch:LibraryPatch | LibraryUpdate[])=>Promise<boolean>;
    query:string;layout:LibraryLayout;filters:string[];sort:'title'|'year'|'added';descending:boolean;
  }=$props();
  function poster(node: HTMLImageElement, path: string) {
    if (!installedFiles()) { node.src = path; return; }
    const abort = new AbortController();
    let url: string | undefined;
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return;
      observer.disconnect();
      void fileBlob(path, abort.signal).then(file => {
        if (abort.signal.aborted) return;
        if (!file?.type.startsWith('image/')) { node.hidden = true; return; }
        url = URL.createObjectURL(file);
        node.src = url;
      });
    });
    observer.observe(node);
    return {destroy() {
      observer.disconnect();
      abort.abort();
      if (url) URL.revokeObjectURL(url);
    }};
  }

  let checked=$state<number[]>([]);
  let search=$state('');
  const collection=$derived(domain==='tv'?'Series':'Movies');
  const ids=$derived(checked.filter(id=>page?.items.some(item=>item.id===id)));
  function load(offset=0) {checked=[];onload(offset);}
  let preset=$state<EpisodeMonitoringPreset | ''>('');
  let pending=$state(false);
  const locked=$derived(parentLocked||pending);
  async function monitor(patch:LibraryPatch | LibraryUpdate[]){
    const targets = Array.isArray(patch) ? patch.map(item => item.id) : ids;
    if(locked || !targets.length || !targets.every(id => ids.includes(id))) return false;
    pending=true;
    try {
      const saved=await onmonitor(targets,patch);
      if(saved){checked=[];preset='';}
      return saved;
    } finally {pending=false;}
  }
</script>

<aside aria-label="Library collection" aria-busy={loading}>
  <div class="row"><h2>{collection}</h2><button disabled={loading} onclick={()=>load(page?.offset??0)}>Refresh library</button></div>
  <LibraryFilters {domain} active={savedFilter} disabled={loading||locked}
    onapply={next=>{checked=[];preset='';onfilter(next);}} />
  {#if loading}<p role="status">Loading library…</p>{/if}
  {#if page && (page.total || query || savedFilter)}
    <form class="row" role="search" onsubmit={e=>{e.preventDefault();query=search.trim();load();}}>
      <label>Filter titles<input type="search" maxlength="120" bind:value={search} /></label>
      <button disabled={loading}>Filter</button>
      {#if query}<button type="button" onclick={()=>{query=search='';load();}}>Clear filter</button>{/if}
    </form>
    <div class="row">
      {#if filters.length}
        <label>Saved title filter<select value={filters.includes(query)?query:''} disabled={loading}
          onchange={event=>{query=search=event.currentTarget.value;load();}}>
          <option value="">All titles</option>
          {#each filters as saved}<option value={saved}>{saved}</option>{/each}
        </select></label>
      {/if}
      <a href={hashFor('ui')}>Manage saved filters</a>
    </div>
    <div class="row">
      <label>Sort by<select bind:value={sort} onchange={()=>queueMicrotask(()=>load())}><option value="title">Title</option><option value="year">Year</option><option value="added">Date added</option></select></label>
      <button aria-pressed={descending} onclick={()=>{descending=!descending;load();}}>Descending</button>
      <div class="actions" role="group" aria-label="Library view">
        <button aria-pressed={layout==='table'} onclick={()=>layout='table'}>Table</button>
        <button aria-pressed={layout==='posters'} onclick={()=>layout='posters'}>Posters</button>
      </div>
    </div>
    <p class="muted" aria-live="polite">{page.total} {query||savedFilter?'matches':'in library'}</p>
    {#if page.items.length}
      <button disabled={locked||loading} onclick={()=>checked=page.items.map(item=>item.id)}>Select titles on this page</button>
    {/if}
    {#if ids.length}
      <div class="actions" role="group" aria-label="Selected titles">
        <strong>{ids.length} selected</strong>
        <button disabled={locked||loading||ids.length>20} onclick={()=>onmove(ids)}>Move selected folders</button>
        {#if ids.length>20}<span>Select at most 20 titles for a folder move.</span>{/if}
        <button disabled={locked||loading||refreshingTitles} onclick={()=>{void onrefresh(ids);checked=[];preset='';}}>Refresh selected metadata</button>
        <button disabled={locked} onclick={()=>monitor({monitored:true})}>Monitor selected</button>
        <button disabled={locked} onclick={()=>monitor({monitored:false})}>Unmonitor selected</button>
        {#if domain==='tv'}
          <EpisodePreset bind:value={preset} disabled={locked} />
          <button disabled={locked||presetLocked||!preset} onclick={()=>preset&&monitor({episode_monitor:preset})}>Apply episode monitoring</button>
          {#if presetLocked}<p>Finish editing or loading the current title before applying a preset.</p>{/if}
        {/if}
        <button disabled={locked||loading||ids.length>25} onclick={()=>ontags(ids)}>Edit tags for selection</button>
        {#if ids.length>25}<p>Choose at most 25 titles for a tag edit.</p>{/if}
        <button disabled={locked} onclick={()=>checked=[]}>Clear selection</button>
        {#key ids.join(',')}
          {#if domain==='tv' && ids.length<=25}
            <SelectedSeasons owners={page.items.filter(item=>ids.includes(item.id))}
              disabled={locked||loading||presetLocked||refreshingTitles} apply={monitor}/>
          {/if}
          <LibraryBulkEditor {domain} count={ids.length} disabled={locked||loading||presetLocked||refreshingTitles} apply={async patch=>{await monitor(patch);}}/>
        {/key}
      </div>
    {/if}
    {#snippet checkbox(item:LibraryItem)}
      <input type="checkbox" disabled={locked} value={item.id} bind:group={checked} aria-label={`Select ${item.title}`} />
    {/snippet}
    {#snippet title(item:LibraryItem)}
      <span class="name" id={`title-${domain}-${item.id}`}>{item.title}<small>{item.year??'Year unknown'}</small></span>
    {/snippet}
    {#snippet details(item:LibraryItem)}
      <span class="metadata">
        <span>{item.settings.profile_name ?? 'No profile'}</span>
        <small>{item.statistics.size_on_disk===null?'Size unknown':formatBytes(item.statistics.size_on_disk)}</small>
      </span>
    {/snippet}
    {#snippet facts(item:LibraryItem)}
      <span class="facts" id={`facts-${domain}-${item.id}`}>{item.statistics.file_count} {item.statistics.file_count===1?'file':'files'}<small>{item.monitored?'Monitored':'Unmonitored'}</small></span>
    {/snippet}
    {#if layout==='table'}
      <table aria-label={collection}>
        <thead><tr><th scope="col">Select</th><th scope="col">Title</th><th scope="col" class="extra">Profile and size</th><th scope="col">Files</th></tr></thead>
        <tbody>
          {#each page.items as item (item.id)}
            <tr>
              <td>{@render checkbox(item)}</td>
              <td><button class="item" disabled={locked} aria-current={selected===item.id?'true':undefined}
                aria-labelledby={`title-${domain}-${item.id} facts-${domain}-${item.id}`} onclick={()=>onselect(item.id)}>{@render title(item)}</button></td>
              <td class="extra">{@render details(item)}</td>
              <td>{@render facts(item)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    {:else}
      <ul class="posters">
        {#each page.items as item (item.id)}
          <li>
            {@render checkbox(item)}
            <button class="item" disabled={locked} aria-current={selected===item.id?'true':undefined} onclick={()=>onselect(item.id)}>
              <span aria-hidden="true" class="cover">
                {item.title.slice(0,2).toUpperCase()}
                {#if item.poster?.startsWith('/api/v1/')}
                  {#key item.poster}<img use:poster={item.poster} loading="lazy" alt="" onerror={event=>event.currentTarget.setAttribute('hidden','')} />{/key}
                {/if}
              </span>
              {@render title(item)}
              {@render facts(item)}
              {@render details(item)}
            </button>
          </li>
        {/each}
      </ul>
    {/if}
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
  .actions{align-items:center} button{font-size:.9rem}
  input[type=checkbox]{width:1.25rem;height:1.25rem;padding:0}
  table{width:100%;table-layout:fixed;border-collapse:collapse;margin-top:1rem;overflow-wrap:anywhere}
  th,td{text-align:start;padding-block:.25rem}th:first-child,td:first-child{width:3.5rem;text-align:center}
  th:last-child,td:last-child{width:min(35%,8rem);text-align:end}td{border-top:1px solid #d7e0e7}
  .item{width:100%;border:0;text-align:start;font-size:1rem;padding:.65rem}
  .name{font-weight:650;overflow-wrap:anywhere}.facts{font-size:.9rem}small{display:block;color:#4b6173;font-weight:400}
  .metadata{overflow-wrap:anywhere;font-size:.9rem}
  @container(max-width:36rem){.extra{display:none}}
  .posters{list-style:none;padding:0;display:grid;grid-template-columns:repeat(auto-fill,minmax(min(100%,9rem),1fr));gap:.75rem}
  .posters li{position:relative;min-width:0}.posters input{position:absolute;top:1rem;left:1rem;z-index:1}
  .posters .item{display:flex;flex-direction:column;align-items:start;gap:.6rem}
  .cover{position:relative;display:grid;place-items:center;aspect-ratio:2/3;width:100%;background:#e4edf5;color:#275475;font-size:2.25rem;font-weight:650}
  img{position:absolute;inset:0;width:100%;height:100%;object-fit:cover}
  .empty{max-width:54ch;margin:2rem auto}.empty ol{padding-inline-start:1.25rem}.empty li{margin-block:.45rem}
  @container(max-width:24rem){.row button{font-size:.83rem}}
  @media(max-width:800px){aside{padding:1rem;border-inline-end:none;border-bottom:1px solid #d7e0e7}}
</style>
