<script lang="ts">
  import { useTranslation } from './i18n';
  import type {EpisodeMonitoringPreset, LibraryItem, LibraryLayout, LibraryPage, LibrarySavedFilter, LibraryPatch, LibraryUpdate, MediaDomain} from './api.generated';
  import {fileBlob, installedFiles, listLibrary} from './api';
  import {completeSelection} from './saved-views';
  import {booleanField,columns as labels,defaultColumns,extraColumns,sortKeys} from './display';
  import type {LibrarySort} from './api.generated';
  import {formatBytes} from './backup-view';
  import LibraryBulkEditor from './LibraryBulkEditor.svelte';
  import LibraryFileActions from './LibraryFileActions.svelte';
  import SelectedSeasons from './SelectedSeasons.svelte';
  import LibraryFilters from '../features/library/LibraryFilters.svelte';
  import EpisodePreset from './EpisodePreset.svelte';
  import {hashFor,libraryHash} from './routes';

<<<<<<< HEAD
  let {domain,columns=defaultColumns,page,savedFilter,onfilter,loading,locked:parentLocked,presetLocked,ontags,onmove,onremove,onfilewrite,onfileschanged,selected,onload,onmonitor,onrefresh,refreshingTitles,query=$bindable(),sort=$bindable(),descending=$bindable(),layout=$bindable(),filters}:{
=======
  const tr = useTranslation();

  let {domain,columns=columnKeys,page,savedFilter,onfilter,loading,locked:parentLocked,presetLocked,ontags,onmove,onremove,onfilewrite,onfileschanged,selected,onload,onmonitor,onrefresh,refreshingTitles,query=$bindable(),sort=$bindable(),descending=$bindable(),layout=$bindable(),filters}:{
>>>>>>> origin/ui/696
    onfilewrite:(busy:boolean)=>void;
    onfileschanged:(event:{domain:MediaDomain;owners:number[]})=>void;
    columns?:LibrarySort[];domain:MediaDomain;page:LibraryPage|null;loading:boolean;locked:boolean;presetLocked:boolean;selected:number|undefined;
    onremove:(items:LibraryItem[])=>void;
    onmove:(ids:number[],owners:LibraryItem[])=>void;
    savedFilter:LibrarySavedFilter|null;onfilter:(value:LibrarySavedFilter|null)=>void;
    ontags:(ids:number[],owners:LibraryItem[])=>void;
    onrefresh:(ids:number[],owners:LibraryItem[])=>Promise<void>;refreshingTitles:boolean;
    onload:(offset:number)=>void;onmonitor:(ids:number[],patch:LibraryPatch | LibraryUpdate[],owners:LibraryItem[])=>Promise<boolean>;
    query:string;layout:LibraryLayout;filters:string[];sort:LibrarySort;descending:boolean;
  }=$props();
  const extra=$derived(extraColumns(columns));
  function cell(item:LibraryItem,key:LibrarySort){
    const value=item.columns?.[key];
    if(value==null)return '—';
    if(booleanField(key,domain))return value==='1'?'Yes':'No';
    return value;
  }
  const showDetails=$derived(columns.includes('profile') || columns.includes('size'));
  const showFacts=$derived(columns.includes('files') || columns.includes('monitoring'));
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
  let selectedMap=$state<Record<number,LibraryItem>>({});
  let search=$state('');
  const collection=$derived(tr(domain==='tv'?'Series':'Movies'));
  // The editor accepts up to 200 titles in one atomic write. Capture them in
  // one server read with the same revision, title term and order as the visible page.
  const editorLimit=200;
  let choosing=$state(false), selectionError=$state(''), selectionVersion=0;
  let captured=$state.raw<{scope:string;result:LibraryPage}|null>(null);
  let lastSignature=$state('');
  const signature=$derived(JSON.stringify([domain,query,savedFilter?.id,savedFilter?.revision,sort,descending]));
  function identity(item:LibraryItem){return item?.media_type===domain?item.id:undefined;}
  const complete=$derived(captured && page && captured.scope===signature &&
    completeSelection(page,captured.result,editorLimit,identity));
  const owners=$derived.by(()=>{
    if(captured)return complete ? captured.result.items : [];
    const byId=new Map<number,LibraryItem>();
    for(const item of Object.values(selectedMap)) if(item.media_type===domain) byId.set(item.id,item);
    for(const item of page?.items ?? []) byId.set(item.id,item);
    return [...byId.values()];
  });
  const ids=$derived(checked.filter(id=>owners.some(item=>item.id===id)));
  const pageIds=$derived(new Set((page?.items ?? []).map(item=>item.id)));
  const otherPageCount=$derived(ids.filter(id=>!pageIds.has(id)).length);
  function clearSelection() {++selectionVersion;checked=[];selectedMap={};captured=null;preset='';selectionError='';}
  let reloaded=$state(false);
  function load(offset=0, paging=false) {
    reloaded=false;
    if(!paging)clearSelection();
    onload(offset);
  }
  $effect(()=>{
    const currentSignature=signature;
    if(lastSignature && lastSignature!==currentSignature) clearSelection();
    lastSignature=currentSignature;
  });
  $effect(()=>{
    if(page && !captured){
      const next={...selectedMap};
      let changed=false;
      for(const item of page.items){
        if(item.id in next && next[item.id]!==item){next[item.id]=item;changed=true;}
      }
      if(changed)selectedMap=next;
    }
  });
  $effect(()=>{
    if(captured && !complete){
      clearSelection();
      selectionError='The matches changed. Select the current titles again.';
    }
  });
  async function selectMatches(){
    if(!page||locked||loading||page.total>editorLimit)return;
    clearSelection();
    const previous=page, scope=signature, version=selectionVersion;
    choosing=true;
    const response=await listLibrary(domain,0,{q:query,saved_filter:savedFilter?.id,
      filter_revision:savedFilter?.revision,sort,descending,limit:editorLimit});
    choosing=false;
    if(version!==selectionVersion || previous!==page || scope!==signature)return;
    if(!response.ok){selectionError=response.error;return;}
    const matches=completeSelection(previous,response.data,editorLimit,identity);
    if(!matches){selectionError='The result changed or was incomplete. Refresh the library and select again.';return;}
    captured={scope,result:response.data};
    checked=matches;
    selectedMap=Object.fromEntries(response.data.items.map(item=>[item.id,item]));
  }
  function selectPage(){
    if(!page||locked||loading)return;
    captured=null;selectionError='';
    const nextMap={...selectedMap};
    const nextIds=[...checked];
    for(const item of page.items){
      if(nextIds.includes(item.id)){nextMap[item.id]=item;continue;}
      if(nextIds.length>=editorLimit)break;
      nextIds.push(item.id);
      nextMap[item.id]=item;
    }
    checked=nextIds;
    selectedMap=nextMap;
  }
  function toggle(item:LibraryItem){
    captured=null;
    if(checked.includes(item.id)){
      checked=checked.filter(id=>id!==item.id);
      const next={...selectedMap};
      delete next[item.id];
      selectedMap=next;
    }else if(ids.length<editorLimit){
      checked=[...checked,item.id];
      selectedMap={...selectedMap,[item.id]:item};
    }
  }
  let preset=$state<EpisodeMonitoringPreset | ''>('');
  let pending=$state(false);
  const locked=$derived(parentLocked||pending||choosing);
  async function monitor(patch:LibraryPatch | LibraryUpdate[]){
    const targets = Array.isArray(patch) ? patch.map(item => item.id) : ids;
    if(locked || targets.length>editorLimit || !targets.length || !targets.every(id => ids.includes(id))) return false;
    pending=true;
    try {
      const saved=await onmonitor(targets,patch,owners);
      if(saved)clearSelection();
      return saved;
    } finally {pending=false;}
  }
</script>

<aside aria-label="Library collection" aria-busy={loading}>
  <div class="row"><h2>{collection}</h2><button disabled={loading} onclick={()=>{load(page?.offset??0);reloaded=true;}}>{tr("Refresh library")}</button></div>
  {#if reloaded && !loading}<p role="status">{tr("Refresh library only reloads the list. To look for files on disk, open a title and scan its folder.")}</p>{/if}
  <LibraryFilters {domain} active={savedFilter} disabled={loading||locked}
    onapply={next=>{clearSelection();onfilter(next);}} />
  {#if loading}<p role="status">{tr("Loading library…")}</p>{/if}
  {#if page && (page.total || query || savedFilter)}
    <form class="row" role="search" onsubmit={e=>{e.preventDefault();query=search.trim();load();}}>
      <label>{tr("Filter titles")}<input type="search" maxlength="120" bind:value={search} /></label>
      <button disabled={loading}>{tr("Filter")}</button>
      {#if query}<button type="button" onclick={()=>{query=search='';load();}}>{tr("Clear filter")}</button>{/if}
    </form>
    <div class="row">
      {#if filters.length}
        <label>{tr("Saved title filter")}<select value={filters.includes(query)?query:''} disabled={loading}
          onchange={event=>{query=search=event.currentTarget.value;load();}}>
          <option value="">{tr("All titles")}</option>
          {#each filters as saved}<option value={saved}>{saved}</option>{/each}
        </select></label>
      {/if}
      <a href={hashFor('ui')}>{tr("Manage saved filters")}</a>
    </div>
    <div class="row">
<<<<<<< HEAD
      <label>Sort by<select bind:value={sort} onchange={()=>queueMicrotask(()=>load())}>{#each sortKeys(domain) as key}<option value={key}>{labels[key]}</option>{/each}</select></label>
      <button aria-pressed={descending} onclick={()=>{descending=!descending;load();}}>Descending</button>
      <div class="actions" role="group" aria-label="Library view">
        <button aria-pressed={layout==='table'} onclick={()=>layout='table'}>Table</button>
        <button aria-pressed={layout==='posters'} onclick={()=>layout='posters'}>Posters</button>
=======
      <label>{tr("Sort by")}<select bind:value={sort} onchange={()=>queueMicrotask(()=>load())}><option value="title">{tr("Title")}</option><option value="year">{tr("Year")}</option><option value="added">{tr("Date added")}</option></select></label>
      <button aria-pressed={descending} onclick={()=>{descending=!descending;load();}}>{tr("Descending")}</button>
      <div class="actions" role="group" aria-label={tr("Library view")}>
        <button aria-pressed={layout==='table'} onclick={()=>layout='table'}>{tr("Table")}</button>
        <button aria-pressed={layout==='posters'} onclick={()=>layout='posters'}>{tr("Posters")}</button>
>>>>>>> origin/ui/696
      </div>
    </div>
    <p class="muted" aria-live="polite">{page.total} {query||savedFilter?'matches':'in library'}</p>
    {#if page.items.length}
      <button disabled={locked||loading||page.items.length>editorLimit} onclick={selectPage}>{tr("Select titles on this page")}</button>
      {#if page.total>page.items.length && page.total<=editorLimit}
        <button disabled={locked||loading} onclick={selectMatches}>{tr("Select all")} {page.total} {tr("matches")}</button>
      {:else if page.total>editorLimit}
        <p>{tr("Bulk edits accept up to")} {editorLimit} {tr("titles. Narrow the results or select individual titles.")}</p>
      {/if}
      {#if choosing}<p role="status">{tr("Checking all matches…")}</p>{/if}
      {#if selectionError}<p role="alert">{selectionError}</p>{/if}
    {/if}
    {#if ids.length}
      {@const selectedItems = owners.filter(item=>ids.includes(item.id))}
      <div class="actions" role="group" aria-label={tr("Selected titles")}>
        <strong>{ids.length} selected{captured?' across all pages':otherPageCount?` (${otherPageCount} on other pages)`:''}</strong>
        <button disabled={locked||loading||ids.length>editorLimit} onclick={()=>onmove(ids,owners)}>Move selected folders</button>
        {#key `${domain}:${ids.join(',')}`}
          <LibraryFileActions {domain} items={selectedItems} disabled={locked||loading||presetLocked||refreshingTitles}
            onwrite={onfilewrite} onchanged={onfileschanged}/>
        {/key}
        <button disabled={locked||loading||presetLocked||refreshingTitles} onclick={()=>onremove(selectedItems)}>{tr("Remove selected from library")}</button>
        <button disabled={locked||loading||refreshingTitles} onclick={()=>{void onrefresh(ids,owners);clearSelection();}}>{tr("Refresh selected metadata")}</button>
        <button disabled={locked} onclick={()=>monitor({monitored:true})}>{tr("Monitor selected")}</button>
        <button disabled={locked} onclick={()=>monitor({monitored:false})}>{tr("Unmonitor selected")}</button>
        {#if domain==='tv'}
          <EpisodePreset bind:value={preset} disabled={locked} />
          <button disabled={locked||presetLocked||!preset} onclick={()=>preset&&monitor({episode_monitor:preset})}>{tr("Apply episode monitoring")}</button>
          {#if presetLocked}<p>{tr("Finish editing or loading the current title before applying a preset.")}</p>{/if}
        {/if}
        <button disabled={locked||loading||ids.length>25} onclick={()=>ontags(ids,owners)}>{tr("Edit tags for selection")}</button>
        {#if ids.length>25}<p>{tr("Choose at most 25 titles for a tag edit.")}</p>{/if}
        <button disabled={locked} onclick={clearSelection}>{tr("Clear selection")}</button>
        {#key ids.join(',')}
          {#if domain==='tv' && ids.length<=25}
            <SelectedSeasons owners={owners.filter(item=>ids.includes(item.id))}
              disabled={locked||loading||presetLocked||refreshingTitles} apply={monitor}/>
          {/if}
          <LibraryBulkEditor {domain} count={ids.length} otherPagesCount={otherPageCount} disabled={locked||loading||presetLocked||refreshingTitles} apply={async patch=>{await monitor(patch);}}/>
        {/key}
      </div>
    {/if}
    {#snippet checkbox(item:LibraryItem)}
      <input type="checkbox" disabled={locked||(!checked.includes(item.id)&&ids.length>=editorLimit)} value={item.id} checked={checked.includes(item.id)} onchange={()=>toggle(item)} aria-label={tr('Select {0}', { 0: item.translated_title ?? item.title })} />
    {/snippet}
    {#snippet title(item:LibraryItem)}
      <span class="name" id={`title-${domain}-${item.id}`}>{item.translated_title ?? item.title}{#if columns.includes('year')}<small>{item.year??tr('Year unknown')}</small>{/if}</span>
    {/snippet}
    {#snippet details(item:LibraryItem)}
      <span class="metadata">
        {#if columns.includes('profile')}<span>{item.settings.profile_name ?? tr('No profile')}</span>{/if}
        {#if columns.includes('size')}<small>{item.statistics.size_on_disk===null?tr('Size unknown'):formatBytes(item.statistics.size_on_disk)}</small>{/if}
      </span>
    {/snippet}
    {#snippet facts(item:LibraryItem)}
      <span class="facts" id={`facts-${domain}-${item.id}`}>{#if columns.includes('files')}{item.statistics.file_count} {item.statistics.file_count===1?'file':'files'}{/if}{#if columns.includes('monitoring')}<small>{item.monitored?tr('Monitored'):tr('Unmonitored')}</small>{/if}</span>
    {/snippet}
    {#if layout==='table'}
<<<<<<< HEAD
      <div class="table-scroll">
      <table aria-label={collection} style:min-width={extra.length?`${28+extra.length*10}rem`:undefined}>
        <thead><tr><th scope="col">Select</th><th scope="col">Title</th>
          {#if showDetails}<th scope="col" class="extra">{columns.includes('profile')?(columns.includes('size')?'Profile and size':'Profile'):'Size'}</th>{/if}
          {#if showFacts}<th scope="col">{columns.includes('files')?'Files':'Monitoring'}</th>{/if}
          {#each extra as key}<th scope="col">{labels[key]}</th>{/each}</tr></thead>
=======
      <table aria-label={collection}>
        <thead><tr><th scope="col">{tr("Select")}</th><th scope="col">{tr("Title")}</th>
          {#if showDetails}<th scope="col" class="extra">{columns.includes('profile')?(columns.includes('size')?tr('Profile and size'):tr('Profile')):tr('Size')}</th>{/if}
          {#if showFacts}<th scope="col">{columns.includes('files')?tr('Files'):tr('Monitoring')}</th>{/if}</tr></thead>
>>>>>>> origin/ui/696
        <tbody>
          {#each page.items as item (item.id)}
            <tr>
              <td>{@render checkbox(item)}</td>
              <td><a class="item" href={libraryHash(domain,item.id)} aria-current={selected===item.id?'true':undefined}
                aria-labelledby={`title-${domain}-${item.id}`+(showFacts?` facts-${domain}-${item.id}`:'')}>{@render title(item)}</a></td>
              {#if showDetails}<td class="extra">{@render details(item)}</td>{/if}
              {#if showFacts}<td>{@render facts(item)}</td>{/if}
              {#each extra as key}<td>{cell(item,key)}</td>{/each}
            </tr>
          {/each}
        </tbody>
      </table>
      </div>
    {:else}
      <ul class="posters">
        {#each page.items as item (item.id)}
          <li>
            {@render checkbox(item)}
            <a class="item" href={libraryHash(domain,item.id)} aria-current={selected===item.id?'true':undefined}>
              <span aria-hidden="true" class="cover">
                {(item.translated_title ?? item.title).slice(0,2).toUpperCase()}
                {#if item.poster?.startsWith('/api/v1/')}
                  {#key item.poster}<img use:poster={item.poster} loading="lazy" alt="" onerror={event=>event.currentTarget.setAttribute('hidden','')} />{/key}
                {/if}
              </span>
              {@render title(item)}
              {#if showFacts}{@render facts(item)}{/if}
              {#if showDetails}{@render details(item)}{/if}
              {#each extra as key}<small>{labels[key]}: {cell(item,key)}</small>{/each}
            </a>
          </li>
        {/each}
      </ul>
    {/if}
    {#if page.total>page.limit}
      <div class="row"><button disabled={loading||!page.offset} onclick={()=>load(Math.max(0,page!.offset-page!.limit),true)}>{tr("Previous library page")}</button>
      <button disabled={loading||page.offset+page.limit>=page.total} onclick={()=>load(page!.offset+page!.limit,true)}>{tr("Next library page")}</button></div>
    {/if}
  {:else if page && !loading}
    <div class="empty">
      <h3>{tr(domain === 'tv' ? 'No series yet' : 'No movies yet')}</h3>
      <p>{tr("Search the catalog for a title, or match folders you already have.")}</p>
      <div class="actions"><a href={`#/add/${domain}`}>{domain==='tv'?tr('Find a series'):tr('Find a movie')}</a><a href={hashFor('import-existing')}>{tr("Import existing folders")}</a></div>
      <h3>{tr("Before the first download")}</h3>
      <ol>
        <li>{tr("Choose a")} {domain==='tv'?tr('TV'):'movie'} {tr("root when adding a title.")}</li>
        <li>{tr("Assign a")} <a href={hashFor('profiles')}>{tr("quality profile")}</a> {tr("that accepts the releases you want.")}</li>
        <li>{tr("Test and enable a matching")} <a href={hashFor('providers')}>{tr("client and indexer")}</a> {tr("with the right category.")}</li>
      </ol>
    </div>
  {/if}
</aside>
<style>
  aside{container-type:inline-size;min-width:0;padding:1.25rem;border-inline-end:1px solid #d7e0e7}
  h2{margin:0;font-size:1.2rem} a{color:var(--link, #164f95);text-underline-offset:.2em} .row{display:flex;flex-wrap:wrap;align-items:end;gap:.65rem;max-width:none}
  .row:first-child{align-items:center;justify-content:space-between} .row label{flex:1 1 9rem;min-width:0}
  .actions{align-items:center} button{font-size:.9rem}
  input[type=checkbox]{width:1.25rem;height:1.25rem;padding:0}
  .table-scroll{overflow-x:auto}
  table{width:100%;table-layout:fixed;border-collapse:collapse;margin-top:1rem;overflow-wrap:anywhere}
  th,td{text-align:start;padding-block:.25rem}th:first-child,td:first-child{width:3.5rem;text-align:center}
  th:last-child,td:last-child{width:min(35%,8rem);text-align:end}td{border-top:1px solid #d7e0e7}
  .item{display:block;width:100%;border-radius:5px;text-decoration:none;font-size:1rem;padding:.65rem}.item:hover{background:#e7eef7}.item:hover .name{text-decoration:underline}.item[aria-current]{background:#e0ebfb;color:#173f79}
  .name{font-weight:650;overflow-wrap:anywhere}.facts{font-size:.9rem}small{display:block;color:var(--muted, #4b6173);font-weight:400}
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
