<script lang="ts">
  import { useTranslation } from './i18n';
  import { confirmation } from './confirmation';
  import { formatInstant } from './instant';
  import {onMount} from 'svelte';
  import { onReconnect } from './connection';
  import {failurePolicy,getHistory,getLibrary,listLanguages,listQualityDefinitions,listSeasonEpisodes,markQueueFailed,selectedSeriesSeasons} from './api';
  import TitlePicker from './TitlePicker.svelte';
  import {episodeCode} from './wanted-view';
  import SavedViews from './SavedViews.svelte';
  import type {Episode,HistoryOrigin,HistoryQuery,LibraryItem,MediaDomain,SourceHistoryEventType} from './api.generated';
  import {buildHistoryQuery,describeHistoryFailure,describeHistoryPage,emptyHistoryForm,formatCustomFormatScore,savedHistoryView,NATIVE_EVENT_LABELS,ORIGIN_LABELS,SOURCE_EVENT_LABELS,type HistoryForm,HISTORY_DEFAULT_LIMIT,HISTORY_MAX_OFFSET,HISTORY_NOTES,type HistoryErrorView,type HistoryEventView,type HistoryMarkFailed,type HistoryPageView} from './history-view';

  const tr = useTranslation();
  let form=$state(emptyHistoryForm()),formErrors=$state<string[]>([]);
  let applied=$state<HistoryQuery|null>(null),page=$state<HistoryPageView|null>(null),failure=$state<HistoryErrorView|null>(null),loading=$state(false);
  let alive=true,epoch=0,attempted:HistoryQuery={limit:HISTORY_DEFAULT_LIMIT,offset:0};
  let eventType=$state(''), quality=$state(''), languages=$state('');
  let markCandidate=$state<{ctx:HistoryMarkFailed;policyRevision:number|null;opener:HTMLButtonElement}|null>(null);
  let marking=$state(false), markNotice=$state(''), markError=$state('');
  const events=$derived(page?.events ?? []);
  const types=$derived([...new Set(events.map(event=>event.eventLabel))].sort());
  const visible=$derived(events.filter(event=>{
    if(eventType && event.eventLabel!==eventType)return false;
    return [quality,languages].every((value,index)=>{
      const term=value.trim().toLocaleLowerCase();
      const matches=(fact:typeof event.columns[number])=>fact.recorded && fact.label===(index===0?'Quality':'Languages') && fact.value.toLocaleLowerCase().includes(term);
      return !term || matches(event.columns[index]) || event.facts.some(matches);
    });
  }));
  const PAGE_SIZES=[25,50,100];
  const both:readonly MediaDomain[]=['tv','movies'];
  type Choice={value:number;label:string};
  let title=$state(''),seasons=$state.raw<number[]>([]),episodes=$state.raw<Episode[]>([]),choiceError=$state('');
  let qualities=$state.raw<Choice[]>([]),recordedLanguages=$state.raw<Choice[]>([]);
  const domains=$derived<readonly MediaDomain[]>(form.mediaType?[form.mediaType]:both);
  const shownEvent=$derived(form.sourceEvent?'source:'+form.sourceEvent:form.origin);
  const named=(item:{title:string;year:number|null})=>item.title+(item.year===null?'':` (${item.year})`);
  function chooseEvent(value:string){
    const source=value.startsWith('source:');
    form.origin=source?'source_snapshot':value as HistoryOrigin|'';
    form.sourceEvent=source?value.slice(7) as SourceHistoryEventType:'';
    if(form.origin!=='source_snapshot')form.qualityId=form.languageId='';
  }
  function chooseMedia(){forgetTitle();form.qualityId=form.languageId='';}
  function forgetTitle(){form.seriesId=form.movieId=form.season=form.episodeId='';title='';choiceError='';}
  function chooseTitle(item:LibraryItem|null){
    forgetTitle();
    if(!item)return;
    title=named(item);
    form.mediaType=item.media_type;
    if(item.media_type==='tv')form.seriesId=String(item.id);else form.movieId=String(item.id);
  }
  // A saved view restores IDs only, so names and choices follow the form.
  $effect(()=>{
    const id=Number(form.seriesId||form.movieId),domain:MediaDomain=form.seriesId?'tv':'movies';
    seasons=[];
    if(!id)return;
    let current=true;
    void Promise.all([getLibrary(domain,id),domain==='tv'?selectedSeriesSeasons([id]):null]).then(([item,page])=>{
      if(!current)return;
      title=item.ok?named(item.data):`${domain==='tv'?'Series':'Movie'} ${id}`;
      if(!item.ok)choiceError=`The title could not be read. ${item.error}`;
      else if(page?.ok)seasons=(page.data.items[0]?.seasons??[]).map(season=>season.number).sort((a,b)=>a-b);
      else if(page)choiceError=`Seasons could not be read. ${page.error}`;
    });
    return()=>{current=false;};
  });
  $effect(()=>{
    const id=Number(form.seriesId),season=form.season;
    episodes=[];
    if(!id||season==='')return;
    let current=true;
    void listSeasonEpisodes(id,Number(season)).then(page=>{
      if(!current)return;
      if(page.ok)episodes=page.data.items;else choiceError=`Episodes could not be read. ${page.error}`;
    });
    return()=>{current=false;};
  });
  $effect(()=>{
    const domain=form.mediaType;
    qualities=[];recordedLanguages=[];
    if(!domain||form.origin!=='source_snapshot')return;
    let current=true;
    void Promise.all([listQualityDefinitions(domain),listLanguages(domain)]).then(([quality,language])=>{
      if(!current)return;
      if(quality.ok)qualities=quality.data.map(row=>({value:row.quality.id,label:row.title}));
      if(language.ok)recordedLanguages=language.data.filter(row=>row.value>=0);
      const failed=[quality,language].find(result=>!result.ok);
      if(failed&&!failed.ok)choiceError=`Qualities and languages could not be read. ${failed.error}`;
    });
    return()=>{current=false;};
  });
  function clearPageFilters(){eventType=quality=languages='';}
  async function requestMarkFailed(event:HistoryEventView, opener:HTMLButtonElement){
    const ctx=event.markFailed;
    if(!ctx||!ctx.command_id||marking||loading)return;
    marking=true;markError='';markNotice='';
    const policy=await failurePolicy(ctx.provider_id,ctx.media_type);
    if(!alive)return;
    marking=false;
    if(!policy.ok){markError=`Could not check failure policy before marking failed: ${policy.error}`;return;}
    if(policy.data.provider_revision!==ctx.provider_revision){
      markError='The download client settings changed since this grab. Refresh Queue or History before marking failed.';
      return;
    }
    markCandidate={ctx,policyRevision:policy.data.revision,opener};
  }
  async function confirmMarkFailed(search:boolean){
    const pending=markCandidate;
    const commandId=pending?.ctx.command_id;
    if(!pending||!commandId||marking)return;
    marking=true;markError='';markNotice='';
    const {ctx,policyRevision}=pending;
    const result=await markQueueFailed({
      receipt_id:ctx.receipt_id,
      provider_id:ctx.provider_id,
      provider_revision:ctx.provider_revision,
      media_type:ctx.media_type,
      target:ctx.target,
      command_id:commandId,
      policy_revision:policyRevision,
      history_search:search,
      confirm:true,
    });
    if(!alive)return;
    marking=false;markCandidate=null;
    if(!result.ok){markError=`Could not mark "${ctx.title}" as failed: ${result.error} Check History before retrying.`;}
    else markNotice=`Marked "${ctx.title}" as failed. Release blocklisted.${search?' Replacement search requested.':''} Client job and files remain in place.`;
    void run(applied??attempted,true);
  }
  async function run(query:HistoryQuery,keepFilters=false){
    const version=++epoch;
    attempted=query;
    loading=true;failure=null;
    const result=await getHistory(query);
    if(!alive||version!==epoch)return;
    loading=false;
    if(!result.ok){failure=describeHistoryFailure(result);return;}
    const described=describeHistoryPage(result.data);
    if(described.kind==='error'){page=null;failure={code:'invalid_response',status:null,title:'Unrecognised response',advice:'The response did not match the history contract and was not displayed.',retryable:true,message:described.message};return;}
    applied=query;page=described.view;if(!keepFilters)clearPageFilters();
  }
  function apply(event?:SubmitEvent){
    event?.preventDefault();
    if(event)form.offset='0';
    const built=buildHistoryQuery(form);
    if(!built.ok){formErrors=built.errors;return;}
    formErrors=[];
    form.offset=String(built.query.offset);
    void run(built.query);
  }
  function reset(){forgetTitle();form=emptyHistoryForm();formErrors=[];void run({limit:HISTORY_DEFAULT_LIMIT,offset:0});}
  function go(offset:number|null){if(offset===null||!applied||loading)return;form.offset=String(offset);void run({...applied,offset});}
  function retry(){void run(attempted);}
  function restore(saved:HistoryForm){forgetTitle();form=saved;apply();}
  onMount(()=>{void run({limit:HISTORY_DEFAULT_LIMIT,offset:0});const forget=onReconnect(()=>{if(!loading)void run(applied??attempted);});return()=>{forget();alive=false;++epoch;};});
</script>
<section class="history" aria-label={tr("History")} aria-busy={loading}>
  <p>{tr("What was grabbed, imported, deleted or failed, together with the events from imported Sonarr and Radarr backups.")}</p>
  {#if loading}<p role="status">{tr("Loading history…")}</p>{/if}
  {#if failure}
    <div role="alert">
      <h2>{failure.title}</h2>
      <p>{failure.advice}</p>
      <p>{tr("Error code:")} <code>{failure.code}</code>{#if failure.status!==null} (HTTP {failure.status}){/if}. {failure.message}</p>
      <button type="button" disabled={loading} onclick={retry}>{tr("Retry")}</button>
    </div>
  {/if}
  {#if page}
    <p role="status">{page.events.length || page.total===0 ? page.rangeLabel : tr('No events on this page. Try the previous page.')}{#if failure} {tr("(previous results, may be out of date)")}{/if}</p>
  {/if}
  <details>
    <summary>{tr("How to read history")}</summary>
    <ul>{#each HISTORY_NOTES as note (note)}<li>{note}</li>{/each}</ul>
  </details>
  <form onsubmit={apply} aria-label={tr("History filters")}>
    <label>{tr("Library")}
      <select aria-label={tr("Library")} bind:value={form.mediaType} onchange={chooseMedia}><option value="">{tr("TV and movies")}</option><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option></select>
    </label>
    <label>{tr("Event")}<select aria-label={tr("Event")} value={shownEvent} onchange={event=>chooseEvent(event.currentTarget.value)}>
      <option value="">{tr("All events")}</option>
      {#each Object.entries(NATIVE_EVENT_LABELS) as [key,label] (key)}<option value={key}>{label}</option>{/each}
      <optgroup label="From Sonarr and Radarr backups">
        <option value="source_snapshot">{ORIGIN_LABELS.source_snapshot}</option>
        {#each Object.entries(SOURCE_EVENT_LABELS) as [key,label] (key)}<option value={'source:'+key}>{label} {tr("(backup)")}</option>{/each}
      </optgroup>
    </select></label>
    {#if form.origin==='source_snapshot' && form.mediaType}
      <label>{tr("Recorded quality")}<select aria-label={tr("Recorded quality")} bind:value={form.qualityId}><option value="">Any</option>{#each qualities as choice (choice.value)}<option value={String(choice.value)}>{choice.label}</option>{/each}</select></label>
      <label>{tr("Recorded language")}<select aria-label={tr("Recorded language")} bind:value={form.languageId}><option value="">Any</option>{#each recordedLanguages as choice (choice.value)}<option value={String(choice.value)}>{choice.label}</option>{/each}</select></label>
    {/if}
    <TitlePicker {domains} chosen={title} onpick={chooseTitle} />
    {#if form.seriesId}
      <label>{tr("Season")}<select aria-label={tr("Season")} bind:value={form.season} onchange={()=>{form.episodeId='';}}><option value="">{tr("All seasons")}</option>{#each seasons as season (season)}<option value={String(season)}>{season===0?tr('Specials'):`Season ${season}`}</option>{/each}</select></label>
      {#if form.season!==''}<label>{tr("Episode")}<select aria-label={tr("Episode")} bind:value={form.episodeId}><option value="">{tr("All episodes")}</option>{#each episodes as episode (episode.id)}<option value={String(episode.id)}>{episodeCode(episode.season,episode.number)} {episode.title??''}</option>{/each}</select></label>{/if}
    {/if}
    <label>{tr("From")}<input type="date" bind:value={form.from} max={form.to||undefined} /></label>
    <label>To<input type="date" bind:value={form.to} min={form.from||undefined} /></label>
    <label>{tr("Order")}<select aria-label={tr("Order")} bind:value={form.order}>
      <option value="newest">{tr("Newest first")}</option><option value="oldest">{tr("Oldest first")}</option>
    </select></label>
    <label>{tr("Events per page")}<select aria-label={tr("Events per page")} bind:value={form.limit}>
      <option value="">{HISTORY_DEFAULT_LIMIT}</option>{#each PAGE_SIZES.filter(size=>size!==HISTORY_DEFAULT_LIMIT) as size (size)}<option value={String(size)}>{size}</option>{/each}
    </select></label>
    {#if choiceError}<p role="alert">{choiceError}</p>{/if}
    {#if formErrors.length}<div role="alert"><p>{tr("Fix these filters before applying:")}</p><ul>{#each formErrors as message (message)}<li>{message}</li>{/each}</ul></div>{/if}
    <button type="submit" disabled={loading}>{tr("Apply filters")}</button>
    <button type="button" disabled={loading} onclick={reset}>{tr("Reset")}</button>
  </form>
  <SavedViews label="History" scope={`history.${form.mediaType||'all'}`} disabled={loading}
    current={()=>form} decode={raw=>savedHistoryView(raw,form.mediaType)} apply={restore} {reset}/>
  {#if page}
    {#if page.events.length}
      <fieldset disabled={loading}>
        <legend>{tr("Filter this history page")}</legend>
        <label>{tr("Event type")}<select aria-label={tr("Event type")} bind:value={eventType}><option value="">{tr("All events")}</option>
          {#each types as type}<option value={type}>{type}</option>{/each}
        </select></label>
        <label>{tr("Recorded quality contains")}<input type="search" maxlength="80" bind:value={quality} /></label>
        <label>{tr("Recorded languages contain")}<input type="search" maxlength="80" bind:value={languages} /></label>
        <button onclick={clearPageFilters}>{tr("Clear page filters")}</button>
      </fieldset>
      <p role="status">{visible.length} of {events.length} events on this page match.</p>
      {#if markNotice}<p role="status">{markNotice}</p>{/if}
      {#if markError}<p role="alert">{markError}</p>{/if}
      {#if markCandidate}
        <div class="confirm" role="alertdialog" aria-labelledby="history-mark-failed-title" aria-describedby="history-mark-failed-detail" tabindex="-1"
          {@attach confirmation(()=>{if(!marking)markCandidate=null;},markCandidate.opener)}>
          <h3 id="history-mark-failed-title">{tr("Mark")} {markCandidate.ctx.title} {tr("as failed?")}</h3>
          <p id="history-mark-failed-detail">{tr("This blocklists the release and prevents import of the whole download, including other episodes in the pack. This cannot be undone. Client job and files remain in place.")}</p>
          <div class="actions">
            <button type="button" class="danger" disabled={marking} onclick={()=>confirmMarkFailed(false)}>{tr("Confirm mark as failed")}</button>
            <button type="button" class="danger" disabled={marking} onclick={()=>confirmMarkFailed(true)}>{tr("Mark as failed and search again")}</button>
            <button type="button" disabled={marking} onclick={()=>{markCandidate=null;}}>{tr("Cancel")}</button>
          </div>
        </div>
      {/if}
      <div class="table-scroll">
        <table class="history-summary" aria-label={tr("History summary")}>
          <thead>
            <tr>
              <th scope="col">{tr("Event")}</th>
              <th scope="col">{tr("Target")}</th>
              <th scope="col">{tr("Custom format score")}</th>
              <th scope="col">{tr("Time")}</th>
              <th scope="col">{tr("Actions")}</th>
            </tr>
          </thead>
          <tbody>
            {#each visible as event (event.key)}
              <tr>
                <td>{event.eventLabel} <small>({event.domain})</small></td>
                <td>{event.target}</td>
                <td>
                  {#if event.customFormatScore!==null}
                    <span class="cf-score">{formatCustomFormatScore(event.customFormatScore)}</span>
                  {:else}
                    <em>{formatCustomFormatScore(null)}</em>
                  {/if}
                  {#if event.customFormats.length}
                    <span class="cf-list">{event.customFormats.join(', ')}</span>
                  {/if}
                </td>
                <td><time datetime={event.time}>{formatInstant(event.time)}</time></td>
                <td>
                  {#if event.markFailed && event.markFailed.command_id}
                    <button type="button" class="danger" disabled={loading||marking||!!markCandidate} onclick={e=>requestMarkFailed(event,e.currentTarget)}>{tr("Mark as failed")}</button>
                  {:else}
                    —
                  {/if}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <ol class="history-list" aria-label={tr("History events")}>
        {#each visible as event (event.key)}
          <li>
            <h2>{event.eventLabel}: {event.target} <small>({event.domain})</small></h2>
            <dl class="release" aria-label={tr("Release details")}>
              {#each event.columns as item (item.label)}
                <div><dt>{item.label}</dt><dd>{#if item.recorded}{item.value}{:else}<em>{item.value}</em>{/if}</dd></div>
              {/each}
            </dl>
            <p>{event.originLabel}</p>
            <p>{event.timeLabel}: <time datetime={event.time}>{formatInstant(event.time)}</time></p>
            <p>{tr("Custom format score:")} {#if event.customFormatScore!==null}<code>{formatCustomFormatScore(event.customFormatScore)}</code>{#if event.customFormats.length}{' '}({event.customFormats.join(', ')}){/if}{:else}<em>{formatCustomFormatScore(null)}</em>{/if}</p>
            {#if event.sourceEventType!==null}<p>{tr("Original source event type:")} <code>{event.sourceEventType}</code>{#if event.sourceCodeNote} — {event.sourceCodeNote}{/if}</p>{/if}
            {#each event.warnings as warning (warning)}<p role="alert">{tr(warning)}</p>{/each}
            <dl>{#each event.facts as item (item.label)}<dt>{item.label}</dt><dd>{#if item.recorded}<code>{item.value}</code>{:else}<em>{item.value}</em>{/if}</dd>{/each}</dl>
          </li>
        {/each}
      </ol>
    {/if}
    {#if page.prevOffset!==null || page.nextOffset!==null}
    <nav aria-label={tr("History pages")}>
      <button type="button" disabled={loading||page.prevOffset===null} onclick={()=>go(page?.prevOffset??null)}>{tr("Previous page")}</button>
      <button type="button" disabled={loading||page.nextOffset===null} onclick={()=>go(page?.nextOffset??null)}>{tr("Next page")}</button>
    </nav>
    {/if}
    {#if page.beyondOffsetCap}<p>{tr("There are more than")} {HISTORY_MAX_OFFSET} {tr("events. Choose a title or dates to reach the rest.")}</p>{/if}
  {:else if !loading && !failure}
    <p role="status">{tr("History has not been loaded.")}</p>
  {/if}
</section>

<style>
  fieldset{display:flex;flex-wrap:wrap;gap:.7rem;align-items:end;min-width:0;margin:1rem 0}
  fieldset label{flex:1 1 12rem;min-width:0;grid-template-columns:minmax(0,1fr)}
  fieldset input,fieldset select{min-width:0;width:100%}
  .history{overflow-wrap:anywhere}
  .release{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,10rem),1fr));gap:.75rem}
  .release dt{font-weight:600}
  .release dd{margin:0}
  summary{cursor:pointer;font-weight:600;padding:.5rem 0}
  .table-scroll{overflow-x:auto;margin:.75rem 0}
  .history-summary{width:100%;border-collapse:collapse;text-align:left}
  .history-summary th,.history-summary td{padding:.5rem;border-bottom:1px solid #cbd5de;vertical-align:top}
  .cf-score{font-weight:600;font-variant-numeric:tabular-nums}
  .cf-list{display:block;font-size:.85rem;color:var(--muted,#4b6173)}
  .confirm{border:2px solid #a12637;padding:1rem;margin:.75rem 0;background:#fff7f8}
  .danger{color:var(--danger,#a12637)}
</style>
