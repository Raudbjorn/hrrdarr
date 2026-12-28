<script lang="ts">
  import { formatInstant } from './instant';
  import {onMount} from 'svelte';
  import { onReconnect } from './connection';
  import {getHistory} from './api';
  import SavedViews from './SavedViews.svelte';
  import type {HistoryQuery} from './api.generated';
  import {buildHistoryQuery,describeHistoryFailure,describeHistoryPage,emptyHistoryForm,savedHistoryView,SOURCE_EVENT_LABELS,type HistoryForm,HISTORY_DEFAULT_LIMIT,HISTORY_MAX_LIMIT,HISTORY_MAX_OFFSET,HISTORY_NOTES,type HistoryErrorView,type HistoryPageView} from './history-view';
  let form=$state(emptyHistoryForm()),formErrors=$state<string[]>([]);
  let applied=$state<HistoryQuery|null>(null),page=$state<HistoryPageView|null>(null),failure=$state<HistoryErrorView|null>(null),loading=$state(false);
  let alive=true,epoch=0,attempted:HistoryQuery={limit:HISTORY_DEFAULT_LIMIT,offset:0};
  let eventType=$state(''), quality=$state(''), languages=$state('');
  const events=$derived(page?.events ?? []);
  const types=$derived([...new Set(events.map(event=>event.eventLabel))].sort());
  const visible=$derived(events.filter(event=>{
    if(eventType && event.eventLabel!==eventType)return false;
    return [quality,languages].every((value,index)=>{
      const term=value.trim().toLocaleLowerCase();
      return !term || event.facts.some(fact=>fact.recorded && fact.label===(index===0?'Quality':'Languages') && fact.value.toLocaleLowerCase().includes(term));
    });
  }));
  function clearPageFilters(){eventType=quality=languages='';}
  async function run(query:HistoryQuery){
    const version=++epoch;
    attempted=query;
    loading=true;failure=null;
    const result=await getHistory(query);
    if(!alive||version!==epoch)return;
    loading=false;
    if(!result.ok){failure=describeHistoryFailure(result);return;}
    const described=describeHistoryPage(result.data);
    if(described.kind==='error'){page=null;failure={code:'invalid_response',status:null,title:'Unrecognised response',advice:'The response did not match the history contract and was not displayed.',retryable:true,message:described.message};return;}
    applied=query;page=described.view;clearPageFilters();
  }
  function apply(event?:SubmitEvent){
    event?.preventDefault();
    const built=buildHistoryQuery(form);
    if(!built.ok){formErrors=built.errors;return;}
    formErrors=[];
    form.limit=String(built.query.limit);form.offset=String(built.query.offset);
    void run(built.query);
  }
  function reset(){form=emptyHistoryForm();formErrors=[];void run({limit:HISTORY_DEFAULT_LIMIT,offset:0});}
  function go(offset:number|null){if(offset===null||!applied||loading)return;form.offset=String(offset);void run({...applied,offset});}
  function retry(){void run(attempted);}
  function restore(saved:HistoryForm){form=saved;apply();}
  onMount(()=>{void run({limit:HISTORY_DEFAULT_LIMIT,offset:0});const forget=onReconnect(()=>{if(!loading)void run(applied??attempted);});return()=>{forget();alive=false;++epoch;};});
</script>
<section class="history" aria-label="History" aria-busy={loading}>
  <p>Read-only history of native imports, deletions and events from uploaded Sonarr/Radarr snapshots. Nothing here can be changed.</p>
  {#if loading}<p role="status">Loading history…</p>{/if}
  {#if failure}
    <div role="alert">
      <h2>{failure.title}</h2>
      <p>{failure.advice}</p>
      <p>Error code: <code>{failure.code}</code>{#if failure.status!==null} (HTTP {failure.status}){/if}. {failure.message}</p>
      <button type="button" disabled={loading} onclick={retry}>Retry</button>
    </div>
  {/if}
  {#if page}
    <p role="status">{page.events.length || page.total===0 ? page.rangeLabel : 'No events at this offset. Try the previous page.'}{#if failure} (previous results, may be out of date){/if}</p>
  {/if}
  <details>
    <summary>How to read history</summary>
    <ul>{#each HISTORY_NOTES as note (note)}<li>{note}</li>{/each}</ul>
  </details>
  <form onsubmit={apply} aria-label="History filters">
    <label>Media type
      <select bind:value={form.mediaType}><option value="">Any</option><option value="tv">TV</option><option value="movies">Movies</option></select>
    </label>
    <label>History order<select bind:value={form.order}>
      <option value="newest">Newest first</option><option value="oldest">Oldest first</option>
    </select></label>
    <label>Event origin<select bind:value={form.origin}>
      <option value="">All origins</option><option value="native_import">Native imports</option>
      <option value="native_deletion">Native deletions</option><option value="source_snapshot">Source snapshots</option>
    </select></label>
    <label>Snapshot event<select bind:value={form.sourceEvent}>
      <option value="">Any recorded event</option>
      {#each Object.entries(SOURCE_EVENT_LABELS) as [key,label] (key)}<option value={key}>{label}</option>{/each}
    </select></label>
    <label>Snapshot quality ID<input bind:value={form.qualityId} inputmode="numeric" /></label>
    <label>Snapshot language ID<input bind:value={form.languageId} inputmode="numeric" /></label>
    <label>Series ID<input bind:value={form.seriesId} inputmode="numeric" autocomplete="off" /></label>
    <label>Season (requires series)<input bind:value={form.season} inputmode="numeric" autocomplete="off" /></label>
    <label>Episode ID<input bind:value={form.episodeId} inputmode="numeric" autocomplete="off" /></label>
    <label>Movie ID<input bind:value={form.movieId} inputmode="numeric" autocomplete="off" /></label>
    <label>From (inclusive, RFC3339 with timezone)<input bind:value={form.from} placeholder="2026-01-02T03:04:05Z" autocomplete="off" /></label>
    <label>To (exclusive, RFC3339 with timezone)<input bind:value={form.to} placeholder="2026-01-03T03:04:05+02:00" autocomplete="off" /></label>
    <label>Limit (1–{HISTORY_MAX_LIMIT})<input bind:value={form.limit} inputmode="numeric" placeholder={String(HISTORY_DEFAULT_LIMIT)} autocomplete="off" /></label>
    <label>Offset (0–{HISTORY_MAX_OFFSET})<input bind:value={form.offset} inputmode="numeric" placeholder="0" autocomplete="off" /></label>
    <p>Movie ID cannot be combined with TV selectors or media type TV; TV selectors cannot be combined with media type Movies.</p>
    {#if formErrors.length}<div role="alert"><p>Fix these filters before applying:</p><ul>{#each formErrors as message (message)}<li>{message}</li>{/each}</ul></div>{/if}
    <button type="submit" disabled={loading}>Apply filters</button>
    <button type="button" disabled={loading} onclick={reset}>Reset</button>
  </form>
  <SavedViews label="History" scope={`history.${form.mediaType||'all'}`} disabled={loading}
    current={()=>form} decode={raw=>savedHistoryView(raw,form.mediaType)} apply={restore} {reset}/>
  {#if page}
    {#if page.events.length}
      <fieldset disabled={loading}>
        <legend>Filter this history page</legend>
        <label>Event type<select bind:value={eventType}><option value="">All events</option>
          {#each types as type}<option value={type}>{type}</option>{/each}
        </select></label>
        <label>Recorded quality contains<input type="search" maxlength="80" bind:value={quality} /></label>
        <label>Recorded languages contain<input type="search" maxlength="80" bind:value={languages} /></label>
        <button onclick={clearPageFilters}>Clear page filters</button>
      </fieldset>
      <p role="status">{visible.length} of {events.length} events on this page match.</p>
      <ol class="history-list" aria-label="History events">
        {#each visible as event (event.key)}
          <li>
            <h2>{event.eventLabel} <small>({event.domain}: {event.target})</small></h2>
            <p><strong>{event.originLabel}</strong></p>
            <p>{event.timeLabel}: <time datetime={event.time}>{formatInstant(event.time)}</time></p>
            {#if event.sourceEventType!==null}<p>Original source event type: <code>{event.sourceEventType}</code>{#if event.sourceCodeNote} — {event.sourceCodeNote}{/if}</p>{/if}
            {#each event.warnings as warning (warning)}<p role="alert">{warning}</p>{/each}
            <dl>{#each event.facts as item (item.label)}<dt>{item.label}</dt><dd>{#if item.recorded}<code>{item.value}</code>{:else}<em>{item.value}</em>{/if}</dd>{/each}</dl>
          </li>
        {/each}
      </ol>
    {/if}
    {#if page.prevOffset!==null || page.nextOffset!==null}
    <nav aria-label="History pages">
      <button type="button" disabled={loading||page.prevOffset===null} onclick={()=>go(page?.prevOffset??null)}>Previous page</button>
      <button type="button" disabled={loading||page.nextOffset===null} onclick={()=>go(page?.nextOffset??null)}>Next page</button>
    </nav>
    {/if}
    {#if page.beyondOffsetCap}<p>More events exist beyond offset {HISTORY_MAX_OFFSET}, which the API cannot page to. Narrow the media type, selectors or dates.</p>{/if}
  {:else if !loading && !failure}
    <p role="status">History has not been loaded.</p>
  {/if}
</section>

<style>
  fieldset{display:flex;flex-wrap:wrap;gap:.7rem;align-items:end;min-width:0;margin:1rem 0}
  fieldset label{flex:1 1 12rem;min-width:0;grid-template-columns:minmax(0,1fr)}
  fieldset input,fieldset select{min-width:0;width:100%}
  .history{overflow-wrap:anywhere}
  summary{cursor:pointer;font-weight:600;padding:.5rem 0}
</style>
