<script lang="ts">
  import {onMount} from 'svelte';
  import type {ApiPage,DiscoveryMovie,DiscoverySort,MinimumAvailability,QualityProfilePage,RootFolder} from './api.generated';
  import {discoverMovies,applyDiscovery,listRootFolders,listQualityProfiles} from './api';
  import {hashFor,libraryHash} from './routes';

  let page=$state<ApiPage<DiscoveryMovie>|null>(null);
  let roots=$state<ApiPage<RootFolder>|null>(null), profiles=$state<QualityProfilePage|null>(null);
  let root=$state<number|null>(null), profile=$state<number|null>(null);
  let availability=$state<MinimumAvailability>('released'), monitored=$state(true);
  let search=$state(''), term=$state(''), sort=$state<DiscoverySort>('title');
  let checked=$state<number[]>([]);
  let loading=$state(false), saving=$state(false), readingRoots=$state(false), readingProfiles=$state(false);
  let failure=$state(''), notice=$state(''), rootError=$state(''), profileError=$state('');
  let added=$state<number[]>([]);
  const busy=$derived(loading||saving);
  const selected=$derived(page?.items.filter(item=>checked.includes(item.tmdb_id))??[]);
  const directory=$derived(roots?.items.find(item=>item.id===root)?.path);

  async function load(offset=0) {
    if (busy) return;
    loading=true;
    checked=[];
    failure='';
    const result=await discoverMovies({q:term,sort,offset,limit:25});
    loading=false;
    if (!result.ok) {page=null;failure=result.error;return;}
    page=result.data;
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
  async function apply(action:'add'|'exclude') {
    if(busy||!selected.length||selected.length>25)return;
    const movies=selected.map(({tmdb_id,title,year})=>({tmdb_id,title,year}));
    if(action==='add' && (!root||!profile||!directory))return;
    if(action==='exclude'&&!window.confirm(`Exclude ${movies.length} selected movies from every movie import list?`))return;
    notice=failure='';added=[];saving=true;
    const result=await applyDiscovery(action==='add'
      ?{action,movies,root_folder_id:root!,quality_profile_id:profile!,minimum_availability:availability,monitored}
      :{action,movies});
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
    notice=action==='add'?`Added ${summary} to the library.`:`Excluded ${summary} from import lists.`;
    await load();
  }
  onMount(()=>{void load();void loadRoots();void loadProfiles();});
</script>

<section aria-labelledby="discovery-heading">
  <h1 id="discovery-heading">Discover movies</h1>
  <p>From the latest saved snapshots of enabled <a href={hashFor('import-lists')}>import lists</a>. Movies already in the library or excluded are hidden.</p>
  <form onsubmit={event=>{event.preventDefault();term=search.trim();void load();}}>
    <label>Movie title<input type="search" maxlength="120" bind:value={search} disabled={busy}/></label>
    <label>Order by<select bind:value={sort} disabled={busy} onchange={()=>queueMicrotask(()=>load())}>
      <option value="title">Title</option><option value="newest">Newest first</option><option value="lists">Most lists</option>
    </select></label>
    <button disabled={busy}>Filter movies</button>
    <button type="button" disabled={busy} onclick={()=>load(page?.offset??0)}>Refresh discovery</button>
  </form>
  {#if loading}<p role="status">Loading movie suggestions…</p>{/if}
  {#if saving}<p role="status">Saving selected movies…</p>{/if}
  {#if failure}<p role="alert">{failure}</p>{/if}
  {#if notice}
    <p role="status">{notice}</p>
    {#each added as id}<a href={libraryHash('movies',id)}>Open movie {id}</a>{' '}{/each}
  {/if}
  {#if page}
    {#if !page.total}
      <p>{term?'No matching movies.':'No new movies. Sync an enabled movie list with TMDB identifiers to find suggestions.'}</p>
    {:else}
      <div class="actions">
        <strong>{page.total} available · {selected.length} selected</strong>
        <button disabled={busy} onclick={()=>checked=page?.items.map(m=>m.tmdb_id)??[]}>Select this page</button>
        <button disabled={busy||!checked.length} onclick={()=>checked=[]}>Clear selection</button>
      </div>
      <ul>
        {#each page.items as movie (movie.tmdb_id)}
          <li><label><input type="checkbox" disabled={busy} value={movie.tmdb_id} bind:group={checked}/>
            <span>{movie.title}{movie.year?' ('+movie.year+')':''}</span>
            <small>TMDB {movie.tmdb_id} · {movie.list_count} {movie.list_count===1?'list':'lists'}</small>
          </label></li>
        {/each}
      </ul>
      {#if page.total>page.limit || page.offset>0}
        <button disabled={busy||!page.offset} onclick={()=>load(Math.max(0,page!.offset-page!.limit))}>Previous suggestions</button>
        <button disabled={busy||page.offset+page.limit>=page.total} onclick={()=>load(page!.offset+page!.limit)}>Next suggestions</button>
      {/if}
      {#if selected.length}
        <fieldset disabled={busy}>
          <legend>Selected movies</legend>
          <div class="actions">
            <label>Movie root<select bind:value={root} disabled={readingRoots}>
              <option value={null}>Choose a root</option>
              {#each roots?.items??[] as item}<option value={item.id}>{item.path}</option>{/each}
            </select></label>
            {#if roots && roots.total>roots.limit}
              <button disabled={readingRoots||!roots.offset} onclick={()=>loadRoots(roots!.offset-roots!.limit)}>Previous roots</button>
              <button disabled={readingRoots||roots.offset+roots.limit>=roots.total} onclick={()=>loadRoots(roots!.offset+roots!.limit)}>Next roots</button>
            {/if}
            <label>Movie profile<select bind:value={profile} disabled={readingProfiles}>
              <option value={null}>Choose a profile</option>
              {#each profiles?.items??[] as item}<option value={item.id}>{item.name}</option>{/each}
            </select></label>
            {#if profiles && profiles.total>profiles.limit}
              <button disabled={readingProfiles||!profiles.offset} onclick={()=>loadProfiles(profiles!.offset-profiles!.limit)}>Previous profiles</button>
              <button disabled={readingProfiles||profiles.offset+profiles.limit>=profiles.total} onclick={()=>loadProfiles(profiles!.offset+profiles!.limit)}>Next profiles</button>
            {/if}
            <label>Minimum availability<select bind:value={availability}>
              <option value="tba">TBA</option><option value="announced">Announced</option><option value="in_cinemas">In cinemas</option><option value="released">Released</option>
            </select></label>
            <label><input type="checkbox" bind:checked={monitored}/> Monitor movies</label>
          </div>
          {#if rootError}<p role="alert">{rootError}</p><button onclick={()=>loadRoots()}>Retry roots</button>
          {:else if roots && !roots.total}<p><a href={hashFor('media-management')}>Configure a movie root</a> before adding movies.</p>{/if}
          {#if profileError}<p role="alert">{profileError}</p><button onclick={()=>loadProfiles()}>Retry profiles</button>
          {:else if profiles && !profiles.total}<p><a href={hashFor('profiles')}>Configure a movie profile</a> before adding movies.</p>{/if}
          <p>Adding records the paths below. No folders are created and no search starts.</p>
          {#if directory}<ul>{#each selected as movie}<li>{directory.replace(/\/$/,'')}/{movie.folder}</li>{/each}</ul>{/if}
          <button disabled={!root||!profile||!directory} onclick={()=>apply('add')}>Add selected movies</button>
          <button onclick={()=>apply('exclude')}>Exclude selected movies</button>
        </fieldset>
      {/if}
    {/if}
  {/if}
</section>

<style>
  section,fieldset { min-width: 0; overflow-wrap: anywhere; }
  form,.actions { display: flex; gap: .75rem; align-items: end; flex-wrap: wrap; }
  label { min-width: 0; }
  input,select { max-width: 100%; }
  input[type=checkbox] { width: 1.2rem; height: 1.2rem; }
  ul { padding: 0; list-style: none; }
  li { padding: .5rem 0; border-block-end: 1px solid #d7e0e7; }
  li label { display: flex; align-items: center; gap: .7rem; cursor: pointer; }
  small { margin-inline-start: auto; }
  fieldset { margin-block: 1rem; border: 1px solid #a5b6c8; }
</style>
