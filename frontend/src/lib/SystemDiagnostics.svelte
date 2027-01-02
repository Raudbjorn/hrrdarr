<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { formatSeconds } from './instant';
  import {onMount} from 'svelte';
  import { onReconnect } from './connection';
  import type {EventPage,LogCatalog,MediaDomain} from './api.generated';
  import {downloadFile,systemEvents,diagnosticLog,readLog,logPath,clearDiagnostics} from './api';
  import {hashFor,libraryHash} from './routes';
  import {eventReason} from './release-reasons';
  import UpdateChecks from './UpdateChecks.svelte';
  import LogFilesTable from '../features/system/LogFilesTable.svelte';

  const tr = useTranslation();

  let {view,onrss}:{view:'events'|'logs'|'update-logs'|'updates';onrss:(domain:MediaDomain)=>void}=$props();
  const stream=$derived(view==='update-logs'?'update':'application');
  const heading=$derived(view==='events'?'System events':view==='updates'?'Updates':view==='logs'?'Application logs':'Update logs');
  let page=$state<EventPage|null>(null), log=$state<LogCatalog|null>(null);
  let selectedFile=$state('');
  let level=$state(''), scope=$state(''), ascending=$state(false);
  let draft=$state(''), search=$state('');
  const filtered=$derived(Boolean(level||scope||search||draft.trim()));
  const activeFile=$derived(selectedFile||log?.files?.[0]?.filename||log?.filename||`${stream}.txt`);
  let loading=$state(false), saving=$state(false), message=$state(''), error=$state('');
  let content=$state('');
  const busy=$derived(loading||saving);
  const stamp=(seconds:number)=>formatSeconds(seconds);
  async function refresh(offset=0){
    if(busy||view==='updates')return;
    loading=true;
    content=error=message='';
    page=null;log=null;
    if(view==='events'){
      const result=await systemEvents({search,level,scope,ascending,offset});
      if(result.ok)page=result.data;
      else error=result.error;
    }else{
      const result=await diagnosticLog(stream);
      if(result.ok){
        log=result.data;
        const available=result.data.files?.map((entry)=>entry.filename)??[];
        if(available.length>0){
          selectedFile=available.includes(selectedFile)?selectedFile:available[0];
        }else{
          selectedFile=result.data.filename;
        }
      }else error=result.error;
    }
    loading=false;
  }
  function applySearch(value:string){
    if(busy)return;
    draft=search=value.trim();
    void refresh();
  }
  async function open(filename = activeFile){
    if(busy)return;
    selectedFile=filename;
    loading=true;error=message=content='';
    const result=await readLog(stream,filename);
    loading=false;
    if(result.ok)content=result.data;
    else error=result.error;
  }
  async function download(filename = activeFile){
    if(busy)return;
    loading=true; error=message='';
    const target=filename;
    if(await downloadFile(logPath(stream,target)+'?download=true',target))message='Download started for '+target+'.';
    else error='Log download failed. Check your session and try again.';
    loading=false;
  }
  async function clear(){
    const through=page?.through??log?.through;
    if(!through||busy||view==='updates'||(view==='events'&&filtered))return;
    const label=view==='events'?'all system events across all pages and both libraries':view==='logs'?'the application log':'the update log';
    if(!await confirmAction('Clear '+label+'? Other diagnostic views will be kept.'))return;
    saving=true;
    error=message='';
    const result=await clearDiagnostics(view==='events'?'events':stream,{through,confirm:true});
    saving=false;
    if(!result.ok){
      error=result.error+' Refresh before trying again.';
      page=null;log=null;content='';
      return;
    }
    await refresh();
    if(!error)message=heading+' cleared.';
  }
  onMount(()=>{void refresh();return onReconnect(()=>{if(!busy)void refresh();});});
</script>

<section aria-labelledby="diagnostic-title">
  <h1 id="diagnostic-title">{heading}</h1>
  <div class="controls">
    {#if view==='events'}
      <form role="search" onsubmit={(event)=>{event.preventDefault();applySearch(draft);}}>
        <label>Search events<input type="search" bind:value={draft} maxlength="128" disabled={busy}
          placeholder={tr("Title, message, source or level")} aria-describedby="event-search-help" /></label>
        <button type="submit" disabled={busy}>{tr("Find events")}</button>
        {#if search||draft}
          <button type="button" disabled={busy} onclick={()=>applySearch('')}>{tr("Reset search")}</button>
        {/if}
      </form>
      <label>{tr("Scope")}<select disabled={busy} bind:value={scope} onchange={()=>queueMicrotask(()=>refresh())}>
        <option value="">{tr("All scopes")}</option><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option><option value="system">{tr("System")}</option>
      </select></label>
      <label>{tr("Level")}<select disabled={busy} bind:value={level} onchange={()=>queueMicrotask(()=>refresh())}>
        <option value="">{tr("All levels")}</option><option value="info">Info</option><option value="warn">{tr("Warning")}</option><option value="error">{tr("Error")}</option>
      </select></label>
      <button disabled={busy} aria-pressed={ascending} onclick={()=>{ascending=!ascending;void refresh();}}>{tr("Oldest first")}</button>
    {/if}
    {#if view!=='updates'}
      <button disabled={busy} onclick={()=>{message='';void refresh();}}>{tr("Refresh")} {heading.toLowerCase()}</button>
    {/if}
    {#if page?.through && !filtered}
      <button disabled={busy} onclick={clear}>{tr("Clear all events")}</button>
    {:else if log?.through}
      <button disabled={busy} onclick={clear}>{tr("Clear")} {stream} log</button>
    {/if}
  </div>
  {#if loading}<p role="status">{tr("Loading")} {heading.toLowerCase()}…</p>{/if}
  {#if saving}<p role="status">{tr("Clearing")} {heading.toLowerCase()}…</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if message}<p role="status">{message}</p>{/if}
  {#if view==='events'}
    <p id="event-search-help">{tr("Search up to 4,096 recent events by title, message, source, scope or level. Open an event for details.")}</p>
    {#if filtered}<p>{tr("Reset the search and filters to clear all events.")}</p>{/if}
    {#if page}
      {#if !page.total}<p>{tr("No matching events.")}</p>{:else}
        <p role="status">{page.total} {page.total===1?'event':'events'}{search?' matching your search':''}</p>
        {#each page.items as event (event.id)}
          <details>
            <summary><time datetime={new Date(event.recorded_at*1000).toISOString()}>{stamp(event.recorded_at)}</time> · {event.level} · {event.scope} · {event.message}{event.subject?` · ${event.subject}`:''}</summary>
            {#if event.error_code}<p>{tr("Reason:")} {eventReason(event.error_code)}. <code>{event.error_code}</code></p>{/if}
            {#if event.library_id&&event.scope!=='system'}<p><a href={libraryHash(event.scope==='tv'?'tv':'movies',event.library_id)}>{tr("Open")} {event.subject??'the title'}</a></p>
            {:else if event.source==='rss'}<p><a href={hashFor('rss')} onclick={()=>onrss(event.scope==='movies'?'movies':'tv')}>{tr("Open RSS")}</a></p>
            {:else if event.source==='download'}<p><a href={hashFor('activity')}>{tr("Open Activity")}</a></p>
            {:else if event.source==='list'}<p><a href={hashFor('import-lists')}>{tr("Open Import lists")}</a></p>{/if}
            {#if event.command_id}<p>{tr("Command")} <code>{event.command_id}</code></p>{/if}
            <p>{tr("Event #")}{event.id} {tr("· Source")} {event.source} · {new Date(event.recorded_at*1000).toISOString()}</p>
          </details>
        {/each}
      {/if}
      {#if page.offset||page.total>page.limit}
        <button disabled={busy||!page.offset} onclick={()=>refresh(Math.max(0,page!.offset-page!.limit))}>{tr("Previous events")}</button>
        <button disabled={busy||page.offset+page.limit>=page.total} onclick={()=>refresh(page!.offset+page!.limit)}>{tr("Next events")}</button>
      {/if}
    {/if}
  {:else if view==='updates'}
    <UpdateChecks />
  {:else}
    {#if stream==='update'}
      <p>{tr("Review version changes here and installation outcomes under Updates. External package manager logs are unavailable.")}</p>
      <div class="controls">
        <a href={hashFor('updates')}>{tr("View recent release checks")}</a>
        <a href={hashFor('logs')}>{tr("View application logs")}</a>
      </div>
    {:else}
      <p>{tr("Structured startup, health and command records. Exports omit raw requests, paths and provider messages.")}</p>
      <a href={hashFor('update-logs')}>{tr("View update logs")}</a>
    {/if}
    {#if log}
      {#if log.records || (log.files && log.files.length > 0)}
        <h2>{activeFile}</h2>
        <p>{log.records} {tr("records")}{log.last_write!==null?' · Last written '+stamp(log.last_write):''}</p>
        <div class="controls">
          {#if log.files && log.files.length > 1}
            <label>{tr("Log file")}<select disabled={busy} bind:value={selectedFile} onchange={()=>{content='';}}>
              {#each log.files as entry (entry.filename)}
                <option value={entry.filename}>{entry.filename}</option>
              {/each}
            </select></label>
          {/if}
          <button disabled={busy} onclick={() => void open()}>{tr("Read log")}</button>
          <button disabled={busy} onclick={() => void download()}>{tr("Download log")}</button>
        </div>
        <LogFilesTable
          {stream}
          catalog={log}
          selectedFile={activeFile}
          {busy}
          onread={(file) => void open(file)}
          ondownload={(file) => void download(file)}
        />
        {#if content}<pre>{content}</pre>{/if}
      {:else}<p>No {stream} {tr("log records.")}</p>{/if}
    {/if}
  {/if}
</section>

<style>
  section { min-width: 0; overflow-wrap: anywhere; }
  form { min-width: 0; }
  input { width: min(28ch, 100%); }
  .controls, form { display: flex; flex-wrap: wrap; align-items: end; gap: .75rem; }
  details { padding-block: .75rem; border-bottom: 1px solid #d7e0e7; }
  summary { cursor: pointer; }
  pre { max-height: 55vh; overflow: auto; white-space: pre-wrap; }
</style>
