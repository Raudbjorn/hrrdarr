<script lang="ts">
  import {onMount} from 'svelte';
  import type {EventPage,LogCatalog,UpdateStatus} from './api.generated';
  import {downloadFile,installedFiles,systemEvents,diagnosticLog,readLog,logPath,clearDiagnostics,updateStatus} from './api';
  import {hashFor} from './routes';
  import UpdateChecks from './UpdateChecks.svelte';

  let {view}:{view:'events'|'logs'|'update-logs'|'updates'}=$props();
  const stream=$derived(view==='update-logs'?'update':'application');
  const heading=$derived(view==='events'?'System events':view==='updates'?'Updates':view==='logs'?'Application logs':'Update logs');
  let page=$state<EventPage|null>(null), log=$state<LogCatalog|null>(null), status=$state<UpdateStatus|null>(null);
  let level=$state(''), scope=$state(''), ascending=$state(false);
  let loading=$state(false), saving=$state(false), message=$state(''), error=$state('');
  let content=$state('');
  const busy=$derived(loading||saving);
  const stamp=(seconds:number)=>new Date(seconds*1000).toLocaleString();
  async function refresh(offset=0){
    if(busy)return;
    loading=true;
    content=error='';
    page=null;log=null;status=null;
    if(view==='events'){
      const result=await systemEvents({level,scope,ascending,offset});
      if(result.ok)page=result.data;
      else error=result.error;
    }else if(view==='updates'){
      const result=await updateStatus();
      if(result.ok)status=result.data;
      else error=result.error;
    }else{
      const result=await diagnosticLog(stream);
      if(result.ok)log=result.data;
      else error=result.error;
    }
    loading=false;
  }
  async function open(){
    if(busy)return;
    loading=true;error='';
    const result=await readLog(stream);
    loading=false;
    if(result.ok)content=result.data;
    else error=result.error;
  }
  async function download(){
    if(busy)return;
    loading=true; error='';
    if(!await downloadFile(logPath(stream)+'?download=true',stream+'.txt'))error='Log download failed. Check your session and try again.';
    loading=false;
  }
  async function clear(){
    const through=page?.through??log?.through;
    if(!through||busy||view==='updates'||(view==='events'&&(level||scope)))return;
    const label=view==='events'?'all system events across all pages and both libraries':view==='logs'?'the application log':'the update log';
    if(!window.confirm('Clear '+label+'? Other diagnostic views will be kept.'))return;
    saving=true;
    error=message='';
    const result=await clearDiagnostics(view==='events'?'events':stream,{through,confirm:true});
    saving=false;
    if(!result.ok){
      error=result.error+' Refresh before trying again.';
      page=null;log=null;content='';
      return;
    }
    message=heading+' cleared.';
    await refresh();
  }
  onMount(()=>{void refresh();});
</script>

<section aria-labelledby="diagnostic-title">
  <h1 id="diagnostic-title">{heading}</h1>
  <div class="controls">
    {#if view==='events'}
      <label>Scope<select disabled={busy} bind:value={scope} onchange={()=>queueMicrotask(()=>refresh())}>
        <option value="">All scopes</option><option value="tv">TV</option><option value="movies">Movies</option><option value="system">System</option>
      </select></label>
      <label>Level<select disabled={busy} bind:value={level} onchange={()=>queueMicrotask(()=>refresh())}>
        <option value="">All levels</option><option value="info">Info</option><option value="warn">Warning</option><option value="error">Error</option>
      </select></label>
      <button disabled={busy} aria-pressed={ascending} onclick={()=>{ascending=!ascending;void refresh();}}>Oldest first</button>
    {/if}
    <button disabled={busy} onclick={()=>{message='';void refresh();}}>Refresh {heading.toLowerCase()}</button>
    {#if page?.through && !scope && !level}
      <button disabled={busy} onclick={clear}>Clear all events</button>
    {:else if log?.through}
      <button disabled={busy} onclick={clear}>Clear {stream} log</button>
    {/if}
  </div>
  {#if loading}<p role="status">Loading {heading.toLowerCase()}…</p>{/if}
  {#if saving}<p role="status">Clearing {heading.toLowerCase()}…</p>{/if}
  {#if error}<p role="alert">{error}</p>{/if}
  {#if message}<p role="status">{message}</p>{/if}
  {#if view==='events'}
    <p>The latest 4,096 startup, health and command transitions are retained. Open an event for details.</p>
    {#if page}
      {#if !page.total}<p>No matching events.</p>{:else}
        <p>{page.total} events</p>
        {#each page.items as event (event.id)}
          <details>
            <summary><time datetime={new Date(event.recorded_at*1000).toISOString()}>{stamp(event.recorded_at)}</time> · {event.level} · {event.scope} · {event.message}</summary>
            <p>Event #{event.id} · Source {event.source} · {new Date(event.recorded_at*1000).toISOString()}</p>
          </details>
        {/each}
      {/if}
      {#if page.offset||page.total>page.limit}
        <button disabled={busy||!page.offset} onclick={()=>refresh(Math.max(0,page!.offset-page!.limit))}>Previous events</button>
        <button disabled={busy||page.offset+page.limit>=page.total} onclick={()=>refresh(page!.offset+page!.limit)}>Next events</button>
      {/if}
    {/if}
  {:else if view==='updates'}
    {#if status}
      <h2>Running hrrdarr {status.version}</h2>
      <p>Updates are managed by the operator. In-app installation is unavailable. Use your deployment process to install a release or roll back.</p>
      <UpdateChecks />
      <a href={hashFor('update-logs')}>View update logs</a>
      <h2>Observed at startup</h2>
      <p>These timestamps show when a version started. Installation dates are unknown.</p>
      {#if status.observations.length}
        <ul>{#each status.observations as item}<li>{stamp(item.observed_at)} · hrrdarr {item.version}</li>{/each}</ul>
      {:else}<p>No recorded startup versions.</p>{/if}
    {/if}
  {:else}
    {#if stream==='update'}
      <p>Version observations from the last 64 starts. External package manager logs are unavailable.</p>
      <div class="controls">
        <a href={hashFor('updates')}>View recent release checks</a>
        <a href={hashFor('logs')}>View application logs</a>
      </div>
    {:else}
      <p>Structured startup, health and command records. Exports omit raw requests, paths and provider messages.</p>
      <a href={hashFor('update-logs')}>View update logs</a>
    {/if}
    {#if log}
      {#if log.records}
        <h2>{log.filename}</h2>
        <p>{log.records} records{log.last_write!==null?' · Last written '+stamp(log.last_write):''}</p>
        <div class="controls">
          <button disabled={busy} onclick={open}>Read log</button>
          {#if installedFiles()}
            <button disabled={busy} onclick={download}>Download log</button>
          {:else}
            <a href={logPath(stream)+'?download=true'} download>Download log</a>
          {/if}
        </div>
        {#if content}<pre>{content}</pre>{/if}
      {:else}<p>No {stream} log records.</p>{/if}
    {/if}
  {/if}
</section>

<style>
  section { min-width: 0; overflow-wrap: anywhere; }
  .controls { display: flex; flex-wrap: wrap; align-items: end; gap: .75rem; }
  details { padding-block: .75rem; border-bottom: 1px solid #d7e0e7; }
  summary { cursor: pointer; }
  pre { max-height: 55vh; overflow: auto; white-space: pre-wrap; }
</style>
