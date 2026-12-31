<script lang="ts">
  import { formatInstant, formatSeconds } from './instant';
  import { confirmation as confirming } from './confirmation';
  import { onMount } from 'svelte';
  import { libraryHash } from './routes';
  import type { ApiPage, BlocklistClearCommand, BlocklistEntry, BlocklistIdentity, BlocklistQuery, MediaDomain } from './api.generated';
  import { blocklistKey, listLibrary, listBlocklist, deleteBlocklistEntry, deleteBlocklistEntries, listBlocklistClearCommands, createBlocklistClearCommand, getBlocklistClearCommand, cancelBlocklistClearCommand, deleteBlocklistClearCommand } from './api';
  let page: ApiPage<BlocklistEntry> | null = $state(null), detail: BlocklistEntry | null = $state(null);
  let media = $state(''), libraryIds = $state<string[]>([]), protocol = $state(''), sort = $state('date'), direction = $state('desc');
  let titles = $state<{id:number; label:string}[]>([]), totalTitles = $state(0), loadingTitles = $state(false);
  let titleError = $state('');
  async function loadTitles() {
    if (!media || loadingTitles) return;
    loadingTitles = true;
    titleError = '';
    const result = await listLibrary(media as MediaDomain, titles.length, {limit:100});
    loadingTitles = false;
    if (!result.ok) { titleError = result.error; return; }
    totalTitles = result.data.total;
    for (const {id,title,year} of result.data.items) {
      titles.push({id, label: year ? title + ' (' + year + ')' : title});
    }
  }
  function changeMedia(event: Event) {
    media = (event.currentTarget as HTMLSelectElement).value;
    libraryIds = []; titles = []; totalTitles = 0; titleError = '';
    void loadTitles();
  }
  let query: BlocklistQuery = $state({limit:25,offset:0}), selected: BlocklistIdentity[] = $state([]);
  let confirmation: {ids:BlocklistIdentity[]; single:boolean} | null = $state(null);
  let busy = $state(false), ready = $state(false), uncertain = $state(false), error = $state(''), notice = $state('');
  let clearDomain = $state(''), pendingClear:MediaDomain|null = $state(null);
  let clearPage:ApiPage<BlocklistClearCommand>|null = $state(null), clearCommand:BlocklistClearCommand|null = $state(null);
  let clearOffset=$state(0), clearBusy=$state(false), clearReady=$state(false), clearUncertain=$state(false), clearError=$state(''), clearNotice=$state(''), deleteClearHistory=$state(false);
  let unknownClearDomain:MediaDomain|null=null;
  let alive = true, clearTimer:ReturnType<typeof setTimeout>|undefined;
  const clearTerminal=(command:BlocklistClearCommand)=>['succeeded','failed','cancelled'].includes(command.status);
  const commandDate=(value:number|null)=>value===null?'Not recorded':formatSeconds(value);
  function later(){clearTimeout(clearTimer);if(alive&&!document.hidden)clearTimer=setTimeout(()=>void readClearCommands(),5000);}
  async function readClearCommands(explicit=false){
    if(!alive||clearBusy||document.hidden)return;
    clearBusy=true;clearTimeout(clearTimer);
    const result=await listBlocklistClearCommands({limit:25,offset:clearOffset,...(unknownClearDomain?{media_type:unknownClearDomain}:{})});
    if(!alive)return;
    let success=result.ok;
    if(result.ok){
      clearPage=result.data;
      if(explicit&&unknownClearDomain)clearCommand=result.data.items.find(command=>command.target.media_type===unknownClearDomain)??null;
      else if(!clearCommand)clearCommand=result.data.items[0]??null;
    }else{clearError=result.error;clearReady=false;}
    if(success&&clearCommand&&!document.hidden){
      const detail=await getBlocklistClearCommand(clearCommand.id);
      if(!alive)return;
      if(detail.ok)clearCommand=detail.data;
      else if(detail.status===404){clearCommand=null;deleteClearHistory=false;}
      else{success=false;clearReady=false;clearError=detail.error;}
    }
    if(success){clearReady=true;if(explicit){clearUncertain=false;unknownClearDomain=null;clearError='';clearNotice='Domain command history checked, including terminal results. A lost response cannot be uniquely matched to a request; inspect this history before deliberately requesting another clear.';}}
    clearBusy=false;later();
  }
  async function clearAction(action:'create'|'cancel'|'delete'){
    if(clearBusy||!clearReady||clearUncertain||uncertain||(action==='create'?!pendingClear:!clearCommand))return;
    const domain=action==='create'?pendingClear!:clearCommand!.target.media_type;
    clearBusy=true;clearTimeout(clearTimer);clearError='';clearNotice='';deleteClearHistory=false;
    const result=action==='create'?await createBlocklistClearCommand({target:{media_type:domain},priority:'normal'}):action==='cancel'?await cancelBlocklistClearCommand(clearCommand!.id):await deleteBlocklistClearCommand(clearCommand!.id);
    if(!alive)return;
    clearBusy=false;pendingClear=null;
    if(result.ok){
      if(action==='delete')clearCommand=null;else clearCommand=result.data as BlocklistClearCommand;
      clearNotice=action==='create'?`Whole ${domain==='tv'?'TV':'Movies'} blocklist clear requested.`:action==='cancel'?'Cancellation requested. Check whether cancellation or the atomic clear completed first.':'Terminal clear command history deleted; blocklist removals remain.';
    }else{clearError=`${result.error}${result.code?` (${result.code})`:''}`;clearUncertain=!result.status||result.code==='blocklist_clear_timeout';if(clearUncertain){unknownClearDomain=domain;clearOffset=0;clearError+=' The request may have committed. Check clear command status before another action. No automatic retry will occur.';}}
    await readClearCommands();
  }

  const key = blocklistKey;
  const languages = (entry:BlocklistEntry) => entry.language_names.join(', ') || 'Unknown';
  const formats = (entry:BlocklistEntry) => entry.custom_formats === null ? 'Unavailable' : entry.custom_formats.join(', ') || 'None';
  const origin = (entry:BlocklistEntry) => entry.failure ? entry.failure.manual ? 'Marked as failed' : 'Failed in the download client' : 'Imported';
  // Entries on other pages are never selected, so the title is always at hand.
  const titleOf = (id:BlocklistIdentity) => page?.items.find(entry=>key(entry.id)===key(id))?.source_title ?? 'Blocklist entry';
  const checked = (id:BlocklistIdentity) => selected.some(item=>key(item)===key(id));
  const date = (value:string|null) => value === null ? 'Unknown' : formatInstant(value);
  function toggle(id:BlocklistIdentity) {selected=checked(id)?selected.filter(item=>key(item)!==key(id)):[...selected,id];}
  async function load(reconcile=false) {
    if (busy || !alive) return;
    busy=true; confirmation=null; selected=[]; detail=null;
    const result=await listBlocklist(query);
    if (!alive) return;
    busy=false;
    if (result.ok) {page=result.data; ready=true; if(reconcile){uncertain=false;error='';notice='Blocklist readback complete. Inspect the current entries before another removal.';}}
    else {ready=false;error=result.error;}
  }
  async function apply() {
    if(busy || uncertain) return;
    if(libraryIds.length>100){error='Select up to 100 titles.';return;}
    const ids=libraryIds.join(',');
    query={limit:25,offset:0,...(media?{media_type:media as MediaDomain}:{}),...(ids?media==='tv'?{series_ids:ids}:{movie_ids:ids}:{}),...(protocol?{protocols:protocol}:{}),sort:sort as BlocklistQuery['sort'],sort_direction:direction as BlocklistQuery['sort_direction']};
    error='';notice='';await load();
  }
  async function remove() {
    if(!confirmation || busy || uncertain || !ready) return;
    const request=confirmation;busy=true;error='';notice='';
    const result=request.single?await deleteBlocklistEntry(request.ids[0]):await deleteBlocklistEntries({ids:request.ids});
    if(!alive)return;
    busy=false;confirmation=null;
    if(result.ok){notice='Blocklist entries removed. Library records, files and client downloads remain intact.';await load();}
    else {error=`${result.error}${result.code?` (${result.code})`:''}`;uncertain=!result.status;if(uncertain)error+=' The response was lost or unreadable; removal may have completed. Refresh blocklist to read back saved state. No automatic removal retry will occur.';}
  }
  onMount(()=>{
    alive=true;void load();void readClearCommands();
    const visibility=()=>{clearTimeout(clearTimer);if(!document.hidden)void readClearCommands();};
    document.addEventListener('visibilitychange',visibility);
    return()=>{alive=false;clearTimeout(clearTimer);document.removeEventListener('visibilitychange',visibility);};
  });
</script>
{#snippet target(entry:BlocklistEntry)}
  {@const id = entry.target.media_type === 'tv' ? entry.target.series_id : entry.target.movie_id}
  <a href={libraryHash(entry.target.media_type, id)}>{entry.library_title}</a>
  {#each entry.episode_titles as title}<small>{title || 'Untitled episode'}</small>{/each}
{/snippet}
<section aria-labelledby="blocklist-heading">
  <div class="heading"><div><h1 id="blocklist-heading">Blocklist</h1><p>Searches and RSS skip these releases. Entries come from downloads that failed here and from imported Sonarr and Radarr snapshots. Remove an entry to allow its release again.</p></div><button disabled={busy} onclick={()=>load(true)}>Refresh blocklist</button></div>
  {#if busy}<p role="status">Reading or updating blocklist…</p>{/if}{#if error}<p role="alert" class="error">{error}</p>{/if}{#if notice}<p role="status">{notice}</p>{/if}
  <form class="filters" onsubmit={(event)=>{event.preventDefault();void apply();}}><fieldset disabled={busy || uncertain || !!confirmation}><legend>Blocklist filters</legend><label>Blocklist media<select value={media} disabled={loadingTitles} onchange={changeMedia}><option value="">All media</option><option value="tv">TV</option><option value="movies">Movies</option></select></label>
    {#if media}
      <label>Library titles<select multiple bind:value={libraryIds}>
        {#each titles as title (title.id)}<option value={String(title.id)}>{title.label}</option>{/each}
      </select></label>
      {#if loadingTitles}<span role="status">Loading titles…</span>
      {:else if titleError}<span role="alert">{titleError}</span><button type="button" onclick={loadTitles}>Retry titles</button>
      {:else if titles.length < totalTitles}<button type="button" onclick={loadTitles}>Load more titles</button>{/if}
      {#if libraryIds.length}<button type="button" onclick={()=>libraryIds=[]}>All titles</button>{/if}
    {/if}
    <label>Blocklist protocol<select bind:value={protocol}><option value="">All protocols, including absent</option><option value="torrent">Torrent</option><option value="usenet">Usenet</option><option value="unknown">Explicitly unknown</option></select></label><label>Sort blocklist by<select bind:value={sort}><option value="date">Date</option><option value="source_title">Source title</option></select></label><label>Blocklist sort direction<select bind:value={direction}><option value="desc">Descending</option><option value="asc">Ascending</option></select></label><button>Apply blocklist filters</button></fieldset></form>
  <section class="surface clear-section" aria-label="Clear whole blocklist domain">
    <h2>Clear an entire domain</h2>
    <p>This is separate from selected-entry removal. It clears every entry in the chosen media domain when the command executes, including entries added while it waits. Current list filters and selection are ignored. Files, library records and client downloads remain.</p>
    <label>Clear domain<select bind:value={clearDomain} disabled={clearBusy||clearUncertain||!!pendingClear}><option value="">Choose a domain explicitly</option><option value="tv">TV</option><option value="movies">Movies</option></select></label>
    <div class="actions"><button disabled={clearBusy||!clearReady||clearUncertain||uncertain||!clearDomain} onclick={()=>{pendingClear=clearDomain as MediaDomain;confirmation=null;}}>Clear entire domain</button><button disabled={clearBusy} onclick={()=>readClearCommands(true)}>Check clear command status</button></div>
    {#if clearBusy}<p role="status">Reading or updating clear commands…</p>{/if}{#if clearError}<p role="alert" class="error">{clearError}</p>{/if}{#if clearNotice}<p role="status">{clearNotice}</p>{/if}
    {#if pendingClear}<section class="confirmation" aria-label="Confirm whole-domain clear" {@attach confirming(()=>{if(!clearBusy)pendingClear=null;})}><h3>Clear the entire {pendingClear==='tv'?'TV':'Movies'} blocklist?</h3><p>All entries present in {pendingClear==='tv'?'TV':'Movies'} when this command executes will be removed, regardless of the current filters, page or selected entries. The other media domain is preserved. Searches can then take those releases again. Importing the same snapshots will not restore cleared entries.</p><div class="actions"><button disabled={clearBusy||clearUncertain} onclick={()=>clearAction('create')}>Confirm clear {pendingClear==='tv'?'TV':'Movies'} blocklist</button><button disabled={clearBusy} onclick={()=>pendingClear=null}>Keep domain blocklist</button></div></section>{/if}
    {#if clearPage}<h3>Clear command history</h3><p>{clearPage.total} clear commands</p><ul>{#each clearPage.items as command (command.id)}<li><button disabled={clearBusy} onclick={()=>{clearCommand=command;deleteClearHistory=false;void readClearCommands();}}>{command.target.media_type} clear: {command.status} ({command.id})</button></li>{/each}</ul><div class="actions"><button disabled={clearBusy||clearOffset===0||clearUncertain} onclick={()=>{clearOffset=Math.max(0,clearOffset-25);void readClearCommands();}}>Previous clear commands</button><button disabled={clearBusy||clearOffset+25>=clearPage.total||clearUncertain} onclick={()=>{clearOffset+=25;void readClearCommands();}}>Next clear commands</button></div>{/if}
    {#if clearCommand}<section aria-label="Clear command detail"><h3>{clearCommand.target.media_type} clear: {clearCommand.status}</h3><dl><dt>Command ID</dt><dd>{clearCommand.id}</dd><dt>Whole media domain</dt><dd>{clearCommand.target.media_type}</dd><dt>Attempts / priority</dt><dd>{clearCommand.attempts} / {clearCommand.priority}</dd><dt>Created</dt><dd>{commandDate(clearCommand.created_at)}</dd><dt>Started</dt><dd>{commandDate(clearCommand.started_at)}</dd><dt>Completed</dt><dd>{commandDate(clearCommand.completed_at)}</dd><dt>Next attempt</dt><dd>{clearTerminal(clearCommand)?'No further attempt':commandDate(clearCommand.next_attempt_at)}</dd><dt>Error</dt><dd>{clearCommand.error_code??'No recorded error'}</dd><dt>Records removed</dt><dd>{clearCommand.status==='succeeded'?clearCommand.records_removed:'No successful clear result from this command'}</dd></dl>
    {#if clearCommand.status==='succeeded'}<p>Clear completed. Refresh blocklist to update the current filtered list.</p>{/if}
    {#if clearTerminal(clearCommand)}<button disabled={clearBusy||clearUncertain} onclick={()=>deleteClearHistory=true}>Delete clear command history</button>{:else}<button disabled={clearBusy||clearUncertain} onclick={()=>clearAction('cancel')}>Cancel clear command</button><p>Cancellation can prevent a queued clear. It cannot undo a clear that already committed.</p>{/if}</section>{/if}
    {#if deleteClearHistory}<section class="confirmation" aria-label="Confirm clear history deletion" {@attach confirming(()=>{if(!clearBusy)deleteClearHistory=false;})}><p>Delete only this terminal clear command history? Removed blocklist entries stay removed.</p><button disabled={clearBusy||clearUncertain} onclick={()=>clearAction('delete')}>Confirm delete clear history</button><button disabled={clearBusy} onclick={()=>deleteClearHistory=false}>Keep clear history</button></section>{/if}
  </section>
  <div class="surface">
    {#if page}<p>{page.total} matching entries. Selection applies only to the current page.</p><button disabled={busy || uncertain || !ready || selected.length===0} onclick={()=>confirmation={ids:[...selected],single:false}}>Remove selected entries ({selected.length})</button><div class="scroll"><table><thead><tr><th scope="col">Select</th><th scope="col">Source title</th><th scope="col">Library target</th><th scope="col">Languages</th><th scope="col">Custom formats</th><th scope="col">Date</th><th scope="col">Protocol</th><th scope="col">Reason</th></tr></thead><tbody>{#each page.items as entry (key(entry.id))}<tr><td><input type="checkbox" aria-label={`Select ${entry.target.media_type} ${entry.source_title}${'source_id' in entry.id ? ` (${entry.id.source_id})` : ''}`} checked={checked(entry.id)} disabled={busy || uncertain || !!confirmation} onchange={()=>toggle(entry.id)} /></td><td><button disabled={busy || !!confirmation} onclick={()=>detail=entry}>{entry.source_title}</button></td><td>{@render target(entry)}</td><td>{languages(entry)}</td><td>{formats(entry)}</td><td>{date(entry.occurred_at)}</td><td>{entry.protocol??'Not supplied'}</td><td>{origin(entry)}</td></tr>{:else}<tr><td colspan="8">No matching blocklist entries.</td></tr>{/each}</tbody></table></div><div class="actions"><button disabled={busy || uncertain || !!confirmation || page.offset===0} onclick={()=>{query={...query,offset:Math.max(0,page!.offset-25)};void load();}}>Previous blocklist page</button><button disabled={busy || uncertain || !!confirmation || page.offset+page.limit>=page.total} onclick={()=>{query={...query,offset:page!.offset+page!.limit};void load();}}>Next blocklist page</button></div>{/if}
    {#if detail}<section aria-label="Blocklist entry detail"><h2>{detail.source_title}</h2><dl><dt>Reason</dt><dd>{origin(detail)}</dd>{#if detail.failure}<dt>Skipped</dt><dd>{detail.failure.scope==='title'?'Every release with this title':detail.failure.scope==='title_from_indexer'?'Every release with this title from its indexer':'This release from its indexer; the same title from another indexer is allowed'}</dd><dt>Indexer</dt><dd>{detail.failure.indexer??'Removed'}</dd>{/if}{#if 'source_id' in detail.id}<dt>Snapshot application</dt><dd>{detail.id.application}</dd><dt>Snapshot fingerprint</dt><dd>{detail.id.fingerprint}</dd><dt>Source record ID</dt><dd>{detail.id.source_id}</dd>{/if}<dt>Library target</dt><dd>{@render target(detail)}</dd><dt>Date</dt><dd>{date(detail.occurred_at)}</dd><dt>Published</dt><dd>{date(detail.published_at)}</dd><dt>Protocol</dt><dd>{detail.protocol??'Not supplied'}</dd><dt>Size (bytes)</dt><dd>{detail.size_bytes??'Unknown'}</dd><dt>Quality ID</dt><dd>{detail.quality?.quality_id??'Unknown'}</dd><dt>Quality revision</dt><dd>{detail.quality?.revision ? `Version ${detail.quality.revision.version}, real ${detail.quality.revision.real}, repack ${detail.quality.revision.is_repack ? 'yes' : 'no'}` : 'Unknown'}</dd><dt>Languages</dt><dd>{languages(detail)}</dd><dt>Custom formats</dt><dd>{formats(detail)}</dd></dl><button disabled={busy || uncertain || !ready} onclick={()=>confirmation={ids:[detail!.id],single:true}}>Remove this entry</button></section>{/if}
    {#if confirmation}<section class="confirmation" aria-label="Confirm blocklist removal" {@attach confirming(()=>{if(!busy)confirmation=null;})}><h2>Remove {confirmation.ids.length} blocklist {confirmation.ids.length===1?'entry':'entries'}?</h2><p>Searches can take the selected releases again. Importing the same snapshot does not bring its entries back. Files, library titles and client downloads stay as they are.</p><ul>{#each confirmation.ids as id (key(id))}<li>{titleOf(id)}{#if 'source_id' in id}<small>{id.application} source record {id.source_id}, {id.fingerprint}</small>{/if}</li>{/each}</ul><div class="actions"><button disabled={busy || uncertain} onclick={remove}>Confirm blocklist removal</button><button disabled={busy} onclick={()=>confirmation=null}>Keep blocklist entries</button></div></section>{/if}
  </div>
</section>
<style>
  .clear-section{margin:1rem 0}.clear-section ul{padding-left:1rem}.clear-section li{margin:.4rem 0;overflow-wrap:anywhere}.clear-section li button{overflow-wrap:anywhere;max-width:100%}.heading{display:flex;justify-content:space-between;align-items:start;gap:1rem}.filters{max-width:none}fieldset{display:flex;gap:1rem;flex-wrap:wrap;border:1px solid #cbd5de;padding:1rem;align-items:end}fieldset label{flex:1;min-width:150px}legend{font-weight:700}.surface{background:#fff;border:1px solid #cbd5de;padding:1.25rem}.scroll{overflow:auto}table{width:100%;border-collapse:collapse;text-align:left}th,td{padding:.8rem .5rem;border-bottom:1px solid #dce3e9;vertical-align:top}td input{width:auto}small{display:block;overflow-wrap:anywhere;color:var(--muted, #596b7b)}.actions{margin-top:1rem}.confirmation{padding:1rem;border-left:3px solid #a12637;background:#fff0f2;margin-top:1rem}@media(max-width:700px){.heading{flex-wrap:wrap}.surface{padding:1rem}}
</style>
