<script lang="ts">
  import { useTranslation } from './i18n';
  import {onDestroy,onMount} from 'svelte';
  import type {DiscoveryPage,DiscoveryRefreshCommand,DiscoverySort,MinimumAvailability,QualityProfilePage,RootFolder,ApiPage,Tag} from './api.generated';
  import {discoverMovies,applyDiscovery,listRootFolders,listQualityProfiles,listTags,startDiscoveryRefresh,getDiscoveryRefresh} from './api';
  import {hashFor,libraryHash} from './routes';
  import ArtworkImage from './ArtworkImage.svelte';
  import { thumbnailPath } from './artwork';
  import {ALL_SOURCES,AVAILABILITY_LABELS,MAX_BATCH,PAGE_SIZE,REFRESH_POLL_MAX_MS,REFRESH_POLL_MS,SOURCES,batchFor,canSearch,defaultsPreview,freshnessLabel,posterPath,refreshActive,sourceBadges,type AddDefaults,type SourceFilter} from './discovery-view';

  const tr = useTranslation();

  let page=$state<DiscoveryPage|null>(null);
  let roots=$state<ApiPage<RootFolder>|null>(null), profiles=$state<QualityProfilePage|null>(null), tags=$state<Tag[]>([]);
  let root=$state<number|null>(null), profile=$state<number|null>(null), tagIds=$state<number[]>([]);
  let availability=$state<MinimumAvailability>('released'), monitored=$state(true), searchOnAdd=$state(false);
  let search=$state(''), term=$state(''), sort=$state<DiscoverySort>('title');
  let sources=$state<SourceFilter>({...ALL_SOURCES});
  let checked=$state<number[]>([]);
  let loading=$state(false), saving=$state(false), refreshing=$state(false), readingRoots=$state(false), readingProfiles=$state(false);
  let failure=$state(''), notice=$state(''), rootError=$state(''), profileError=$state(''), tagError=$state(''), refreshError=$state('');
  let added=$state<number[]>([]);
  // Bumped when a refresh settles, so posters that failed before it are tried again.
  let artworkAttempt=$state(0);
  let now=$state(Math.floor(Date.now()/1000));
  let stopped=false, followed='';
  const busy=$derived(loading||saving);
  const selected=$derived(page?.items.filter(item=>checked.includes(item.tmdb_id))??[]);
  const directory=$derived(roots?.items.find(item=>item.id===root)?.path);
  const defaults=$derived<AddDefaults>({
    root,rootPath:directory,profile,profileName:profiles?.items.find(item=>item.id===profile)?.name,
    monitored,availability,tags:tagIds,tagLabels:new Map(tags.map(tag=>[tag.id,tag.label])),search:searchOnAdd,
  });
  const preview=$derived(defaultsPreview(defaults));
  const noSource=$derived(SOURCES.every(({key})=>!sources[key]));

  // Later pages carry the first page's feed revision; a refresh in between restarts from page one.
  // With every source off nothing is shown or selectable; turning one on again reloads.
  async function load(offset=0) {
    if (busy) return;
    if (noSource) {page=null;checked=[];return;}
    loading=true;
    checked=[];
    failure='';
    const revision=offset>0?page?.feed.revision:undefined;
    const result=await discoverMovies({q:term,sort,offset,limit:PAGE_SIZE,...sources,revision});
    loading=false;
    now=Math.floor(Date.now()/1000);
    if (!result.ok) {
      page=null;
      failure=result.error;
      if(result.code==='discovery_feed_changed'){failure='Suggestions were refreshed while you browsed. Showing the first page again.';void load();}
      return;
    }
    page=result.data;
    // A refresh queued elsewhere (another tab, a compatibility read) is followed like our own.
    // Each command is followed once, so one that outlives the poll window is not polled forever.
    const active=page.feed.refresh;
    if(active&&refreshActive(page.feed)&&!refreshing&&active.id!==followed)void watch(active);
  }
  async function loadRoots(offset=0) {
    readingRoots=true;rootError='';root=null;
    const result=await listRootFolders('movies',offset);
    readingRoots=false;
    if(result.ok)roots=result.data;
    else {roots=null;rootError=result.error;}
  }
  async function loadProfiles(offset=0) {
    readingProfiles=true;profileError='';profile=null;
    const result=await listQualityProfiles('movies',offset);
    readingProfiles=false;
    if(result.ok)profiles=result.data;
    else {profiles=null;profileError=result.error;}
  }
  async function loadTags() {
    tagError='';
    const result=await listTags('movies');
    if(result.ok)tags=result.data;
    else {tags=[];tagError=result.error;}
  }
  async function refreshFeed() {
    if(refreshing)return;
    refreshing=true;refreshError='';
    const started=await startDiscoveryRefresh();
    if(!started.ok){refreshing=false;refreshError=started.error;return;}
    await watch(started.data);
  }
  // Polls one refresh command until it settles or the poll window ends, then reloads the feed.
  async function watch(command:DiscoveryRefreshCommand) {
    refreshing=true;refreshError='';followed=command.id;
    const deadline=Date.now()+REFRESH_POLL_MAX_MS;
    while(!stopped&&refreshActive({refresh:command})&&Date.now()<deadline){
      await new Promise(resolve=>setTimeout(resolve,REFRESH_POLL_MS));
      const next=await getDiscoveryRefresh(command.id);
      if(!next.ok){refreshError=next.error;break;}
      command=next.data;
    }
    refreshing=false;
    if(stopped)return;
    artworkAttempt+=1;
    if(command.status==='failed')refreshError='Suggestions could not be refreshed. The metadata service was unavailable; earlier suggestions are kept.';
    else if(refreshActive({refresh:command})&&!refreshError)refreshError='The refresh is still running. Reload discovery later to see new suggestions.';
    await load();
  }
  function toggleSource(key:keyof SourceFilter,on:boolean){
    sources={...sources,[key]:on};
    queueMicrotask(()=>load());
  }
  async function apply(action:'add'|'exclude') {
    if(busy||!page)return;
    const batch=batchFor(action,selected,page.feed.revision,defaults);
    if(!batch)return;
    if(action==='exclude'&&!window.confirm(`Exclude ${batch.movies.length} selected movies from every movie import list?`))return;
    notice=failure='';added=[];saving=true;
    const result=await applyDiscovery(batch);
    saving=false;
    if(!result.ok) {
      failure=result.error;
      if(!result.status||result.status>=500||result.status===409){
        failure+=' Refresh discovery and check the library and exclusions before trying again.';
        page=null;checked=[];
      }
      return;
    }
    added=result.data.added;
    const count=action==='add'?added.length:result.data.excluded.length;
    const summary=`${count} ${count===1?'movie':'movies'}`;
    const searches=result.data.searches.length;
    notice=action==='add'
      ?`Added ${summary} to the library.${searches?` Queued a search for ${searches===1?'it':'each of them'}.`:''}`
      :`Excluded ${summary} from import lists.`;
    await load();
  }
  onMount(()=>{void load();void loadRoots();void loadProfiles();void loadTags();});
  onDestroy(()=>{stopped=true;});
</script>

<section aria-labelledby="discovery-heading">
  <h1 id="discovery-heading">{tr("Discover movies")}</h1>
  <p>{tr("Suggestions from the latest saved snapshots of enabled")} <a href={hashFor('import-lists')}>{tr("import lists")}</a>{tr(", plus trending, popular and recommended movies from the metadata service. Movies already in the library or excluded are hidden.")}</p>
  <div class="actions">
    {#if page}<p role="status">{freshnessLabel(page.feed,now)}</p>{/if}
    <button type="button" disabled={refreshing||refreshActive(page?.feed??null)} onclick={refreshFeed}>{tr("Refresh suggestions")}</button>
  </div>
  {#if refreshing}<p role="status">{tr("Fetching trending, popular and recommended movies…")}</p>{/if}
  {#if refreshError}<p role="alert">{refreshError}</p>{/if}
  <fieldset class="sources" disabled={busy}>
    <legend>{tr("Sources")}</legend>
    {#each SOURCES as source (source.key)}
      <label><input type="checkbox" checked={sources[source.key]} onchange={event=>toggleSource(source.key,event.currentTarget.checked)}/> {source.label}</label>
    {/each}
    {#if noSource}<p role="alert">{tr("Choose at least one source.")}</p>{/if}
  </fieldset>
  <form onsubmit={event=>{event.preventDefault();term=search.trim();void load();}}>
    <label>{tr("Movie title")}<input type="search" maxlength="120" bind:value={search} disabled={busy}/></label>
    <label>{tr("Order by")}<select bind:value={sort} disabled={busy} onchange={()=>queueMicrotask(()=>load())}>
      <option value="title">{tr("Title")}</option><option value="newest">{tr("Newest first")}</option><option value="lists">{tr("Most lists")}</option><option value="rank">{tr("Feed rank")}</option>
    </select></label>
    <button disabled={busy||noSource}>{tr("Filter movies")}</button>
    <button type="button" disabled={busy||noSource} onclick={()=>load()}>{tr("Refresh discovery")}</button>
  </form>
  {#if loading}<p role="status">{tr("Loading movie suggestions…")}</p>{/if}
  {#if saving}<p role="status">{tr("Saving selected movies…")}</p>{/if}
  {#if failure}<p role="alert">{failure}</p>{/if}
  {#if notice}
    <p role="status">{tr(notice)}</p>
    {#each added as id}<a href={libraryHash('movies',id)}>{tr("Open movie")} {id}</a>{' '}{/each}
  {/if}
  {#if page}
    {#if !page.total}
      <p>{term?tr('No matching movies.'):tr('No new movies. Sync an enabled movie list with TMDB identifiers or refresh suggestions to find movies.')}</p>
    {:else}
      <div class="actions">
        <strong>{page.total} {tr("available ·")} {selected.length} selected</strong>
        <button disabled={busy} onclick={()=>checked=page?.items.slice(0,MAX_BATCH).map(m=>m.tmdb_id)??[]}>{tr("Select this page")}</button>
        <button disabled={busy||!checked.length} onclick={()=>checked=[]}>{tr("Clear selection")}</button>
      </div>
      <ul>
        {#each page.items as movie (movie.tmdb_id)}
          <li><label><input type="checkbox" disabled={busy} value={movie.tmdb_id} bind:group={checked}/>
            <span class="poster"><ArtworkImage path={thumbnailPath(posterPath(movie.tmdb_id))} attempt={artworkAttempt} alt="" fallback="No poster" /></span>
            <span>{movie.title}{movie.year?' ('+movie.year+')':''}</span>
            <small>TMDB {movie.tmdb_id}{#each sourceBadges(movie) as badge} · <span class="badge">{badge}</span>{/each}</small>
          </label></li>
        {/each}
      </ul>
      {#if page.total>page.limit || page.offset>0}
        <button disabled={busy||!page.offset} onclick={()=>load(Math.max(0,page!.offset-page!.limit))}>{tr("Previous suggestions")}</button>
        <button disabled={busy||page.offset+page.limit>=page.total} onclick={()=>load(page!.offset+page!.limit)}>{tr("Next suggestions")}</button>
      {/if}
      {#if selected.length}
        <fieldset disabled={busy}>
          <legend>{tr("Selected movies")}</legend>
          <div class="actions">
            <label>{tr("Movie root")}<select bind:value={root} disabled={readingRoots}>
              <option value={null}>{tr("Choose a root")}</option>
              {#each roots?.items??[] as item}<option value={item.id}>{item.path}</option>{/each}
            </select></label>
            {#if roots && roots.total>roots.limit}
              <button disabled={readingRoots||!roots.offset} onclick={()=>loadRoots(roots!.offset-roots!.limit)}>{tr("Previous roots")}</button>
              <button disabled={readingRoots||roots.offset+roots.limit>=roots.total} onclick={()=>loadRoots(roots!.offset+roots!.limit)}>{tr("Next roots")}</button>
            {/if}
            <label>{tr("Movie profile")}<select bind:value={profile} disabled={readingProfiles}>
              <option value={null}>{tr("Choose a profile")}</option>
              {#each profiles?.items??[] as item}<option value={item.id}>{item.name}</option>{/each}
            </select></label>
            {#if profiles && profiles.total>profiles.limit}
              <button disabled={readingProfiles||!profiles.offset} onclick={()=>loadProfiles(profiles!.offset-profiles!.limit)}>{tr("Previous profiles")}</button>
              <button disabled={readingProfiles||profiles.offset+profiles.limit>=profiles.total} onclick={()=>loadProfiles(profiles!.offset+profiles!.limit)}>{tr("Next profiles")}</button>
            {/if}
            <label>{tr("Minimum availability")}<select bind:value={availability}>
              {#each Object.entries(AVAILABILITY_LABELS) as [value,label]}<option {value}>{label}</option>{/each}
            </select></label>
            <label><input type="checkbox" bind:checked={monitored}/> {tr("Monitor movies")}</label>
            <label><input type="checkbox" bind:checked={searchOnAdd} disabled={!monitored}/> {tr("Search on add")}</label>
          </div>
          <fieldset class="tags">
            <legend>{tr("Tags")}</legend>
            {#each tags as tag (tag.id)}
              <label><input type="checkbox" value={tag.id} bind:group={tagIds}/> {tag.label}</label>
            {:else}<span>{tr("No movie tags exist.")}</span>{/each}
          </fieldset>
          {#if tagError}<p role="alert">{tagError}</p><button onclick={loadTags}>{tr("Retry tags")}</button>{/if}
          {#if rootError}<p role="alert">{rootError}</p><button onclick={()=>loadRoots()}>{tr("Retry roots")}</button>
          {:else if roots && !roots.total}<p><a href={hashFor('media-management')}>{tr("Configure a movie root")}</a> {tr("before adding movies.")}</p>{/if}
          {#if profileError}<p role="alert">{profileError}</p><button onclick={()=>loadProfiles()}>{tr("Retry profiles")}</button>
          {:else if profiles && !profiles.total}<p><a href={hashFor('profiles')}>{tr("Configure a movie profile")}</a> {tr("before adding movies.")}</p>{/if}
          <section aria-labelledby="discovery-defaults">
            <h2 id="discovery-defaults">{tr("Settings for")} {selected.length} {selected.length===1?'movie':'movies'}</h2>
            <dl>{#each preview as row}<dt>{row.label}</dt><dd>{row.value}</dd>{/each}</dl>
          </section>
          <p>{canSearch(defaults)
            ?'Adding records the paths below, with the TMDb ID added if another title uses that folder. No folders are created. After each movie’s metadata refreshes, a background search starts for it.'
            :tr('Adding records the paths below, with the TMDb ID added if another title uses that folder. No folders are created and no search starts.')}</p>
          {#if directory}<ul>{#each selected as movie}<li>{directory.replace(/\/$/,'')}/{movie.folder}{movie.folder_final?'':' (suggested by a list)'}</li>{/each}</ul>
            {#if selected.some(movie=>!movie.folder_final)}<p>{tr("A folder suggested by a list can change: adding the movie looks up its title and year first.")}</p>{/if}{/if}
          <button disabled={!root||!profile||!directory} onclick={()=>apply('add')}>{tr("Add selected movies")}</button>
          <button onclick={()=>apply('exclude')}>{tr("Exclude selected movies")}</button>
        </fieldset>
      {/if}
    {/if}
  {/if}
</section>

<style>
  section,fieldset { min-width: 0; overflow-wrap: anywhere; }
  form,.actions,.sources,.tags { display: flex; gap: .75rem; align-items: end; flex-wrap: wrap; }
  label { min-width: 0; }
  input,select { max-width: 100%; }
  input[type=checkbox] { width: 1.2rem; height: 1.2rem; }
  ul { padding: 0; list-style: none; }
  li { padding: .5rem 0; border-block-end: 1px solid #d7e0e7; }
  li label { display: flex; align-items: center; gap: .7rem; cursor: pointer; }
  small { margin-inline-start: auto; }
  fieldset { margin-block: 1rem; border: 1px solid #a5b6c8; }
  .poster { display: block; inline-size: 46px; block-size: 69px; flex: none; border-radius: 3px; overflow: hidden; background: #e4ebf1; }
  .badge { white-space: nowrap; }
  dl { display: grid; grid-template-columns: max-content 1fr; gap: .25rem 1rem; }
  dt { font-weight: 600; }
  dd { margin: 0; }
  h2 { font-size: 1rem; }
</style>
