<script lang="ts">
  import { useTranslation } from './i18n';
  import {onDestroy,tick} from 'svelte';
  import {getFolderRenamePreview,listMoves,listRootFolders,previewMove,readMove,submitMove,validUuid} from './api';
  import type {ApiPage,LibraryItem,MediaDomain,MoveBatch,RootFolder} from './api.generated';
  import {formatBytes} from './backup-view';

  const tr = useTranslation();

  let {domain,active,locked,onwrite,oncomplete}:{
    domain:MediaDomain;active:boolean;locked:boolean;
    onwrite:(writing:boolean)=>void;
    oncomplete:(result:{domain:MediaDomain;commandId:string;owners:number[]})=>void;
  }=$props();
  let panel:HTMLDetailsElement;
  let heading:HTMLElement;
  let open=$state(false),busy=$state(false),loadingRoots=$state(false),loadingHistory=$state(false);
  let folderName=$state(''),suggestion=$state('');
  let owners=$state<LibraryItem[]>([]);
  let roots=$state<ApiPage<RootFolder>|null>(null);
  let root=$state<number|null>(null),naming=$state(false),consent=$state(false);
  let batch=$state<MoveBatch|null>(null),preview=$state(false),receipt=$state('');
  let history=$state<string[]>([]),selectedReceipt=$state('');
  let error=$state(''),rootError=$state(''),historyError=$state('');
  let alive=true;
  let published=new Set<number>();
  const ready=$derived(preview && batch && batch.items.every(item=>item.phase==='preview' && !item.error_code));
  const pending=$derived(!preview && batch?.items.some(item=>['queued','moving'].includes(item.phase)));
  const attention=$derived(batch?.items.some(item=>item.phase==='attention'));
  const queued=$derived(batch?.items.some(item=>item.phase==='queued'));
  const label=$derived(domain==='tv'?'TV series':'movies');

  onDestroy(()=>{alive=false;});
  $effect(()=>{
    if(!active || !open || busy || error || !pending || !receipt)return;
    const id=receipt;
    const timer=setTimeout(()=>void observe(id),2000);
    return ()=>clearTimeout(timer);
  });

  export async function choose(items:LibraryItem[]){
    if(busy || !items.length || items.length>200 || items.some(item=>item.media_type!==domain))return;
    owners=items.slice();
    root=null;
    naming=false;
    folderName=items.length===1?items[0].path.split('/').at(-1)??'':'';
    suggestion=folderName;
    reset();
    panel.open=true;
    await tick();
    if(alive)heading.focus();
    if(items.length!==1)return;
    const selection=owners;
    const result=await getFolderRenamePreview(domain,[items[0].id]);
    if(!alive||selection!==owners||busy||batch||!result.ok)return;
    const proposed=result.data.items.find(item=>item.existing_path===items[0].path)?.new_path;
    if(proposed&&result.data.folder_format){
      const untouched=folderName===suggestion;
      suggestion=proposed.split('/').at(-1)??suggestion;
      if(untouched){folderName=suggestion;naming=true;}
    }
  }
  function reset(){
    consent=false;
    preview=false;
    batch=null;
    error='';
    receipt='';
    published.clear();
  }
  async function loadRoots(offset=0){
    if(loadingRoots)return;
    loadingRoots=true;
    rootError='';
    root=null;
    if(preview)reset();
    const result=await listRootFolders(domain,offset);
    if(!alive)return;
    loadingRoots=false;
    roots=result.ok?result.data:null;
    if(!result.ok)rootError=result.error;
  }
  async function reloadHistory(){
    if(loadingHistory)return;
    loadingHistory=true;
    historyError='';
    const result=await listMoves(domain);
    if(!alive)return;
    loadingHistory=false;
    if(!result.ok){historyError=result.error;return;}
    history=result.data.filter(validUuid);
    if(!history.includes(selectedReceipt))selectedReceipt=history[0]??'';
  }
  function toggle(){
    open=panel.open;
    if(!open)return;
    if(!roots)void loadRoots();
    void reloadHistory();
  }
  function matches(data:MoveBatch,id?:string){
    return data.media_type===domain && validUuid(data.id) && (!id||data.id===id) &&
      data.items.length>0 && data.items.length<=200 && new Set(data.items.map(i=>i.owner_id)).size===data.items.length;
  }
  async function plan(){
    if(locked||busy||root===null||!owners.length)return;
    reset();
    busy=true;
    const result=await previewMove(domain,{owner_ids:owners.map(item=>item.id),destination_root_id:root,apply_naming:naming,
      ...(owners.length===1&&!naming?{folder_name:folderName}:{})});
    if(!alive)return;
    busy=false;
    if(!result.ok){error=result.error;return;}
    const data=result.data;
    if(!matches(data)||data.items.length!==owners.length||data.items.some(item=>
      !owners.some(owner=>owner.id===item.owner_id && (item.phase==='blocked'||owner.path===item.source)))){
      error='The preview does not match the selected folders. Reload the library and select them again.';
      return;
    }
    batch=data;
    preview=true;
  }
  function update(data:MoveBatch){
    batch=data;
    const owners=data.items.filter(i=>i.phase==='complete'&&!published.has(i.owner_id)).map(i=>i.owner_id);
    if(owners.length){
      owners.forEach(id=>published.add(id));
      oncomplete({domain,commandId:data.id,owners});
    }
  }
  async function observe(id:string,action?:'cancel'|'retry'|'submit'){
    if(busy||!validUuid(id)||(action&&locked))return;
    if(action==='submit'&&(!consent||!ready||batch?.id!==id))return;
    if(action==='retry'&&!window.confirm('Retry all folders needing attention after checking the source, destination and recovery locations?'))return;
    if(action==='cancel'&&!window.confirm('Cancel queued folders? Transfers already moving will continue.'))return;
    if(id!==receipt)reset();
    receipt=id;
    preview=consent=false;
    busy=true;
    error='';
    if(action)onwrite(true);
    const result=action==='submit'?await submitMove(domain,{preview_id:id,confirm:true}):await readMove(domain,id,action);
    if(action)onwrite(false);
    if(!alive)return;
    busy=false;
    if(!result.ok||!matches(result.data,id)){
      error=(result.ok?'Unexpected move receipt.':result.error)+(action?' Check this receipt before taking further action.':'');
      return;
    }
    update(result.data);
    if(action)void reloadHistory();
  }
</script>

<details bind:this={panel} ontoggle={toggle}>
  <summary>Folder moves and receipts</summary>
  <section aria-label={tr("Library folder moves")} aria-busy={busy}>
    <h2 tabindex="-1" bind:this={heading}>{tr("Move")} {label}</h2>
    {#if !owners.length}
      <p>{tr("Choose Move folder on a title, or select up to 200 titles across library pages and choose Move selected folders.")}</p>
    {:else}
      <p>{tr("Selected")} {label}: {owners.map(item=>item.title).join(', ')}</p>
      <fieldset disabled={busy||locked||loadingRoots}>
        <legend>{tr("Destination")}</legend>
        {#if loadingRoots}<p role="status">{tr("Loading root folders…")}</p>
        {:else if rootError}<p role="alert">{rootError}</p>
        {:else if roots?.items.length}
          <label>{tr("Destination root")}
            <select bind:value={root} onchange={reset}>
              <option value={null}>{tr("Choose a folder")}</option>
              {#each roots.items as folder (folder.id)}
                <option value={folder.id} disabled={folder.media_type!==domain||folder.accessible===false||folder.writable===false}>{folder.path}</option>
              {/each}
            </select>
          </label>
          {#if roots.total>roots.limit}
            <button disabled={!roots.offset} onclick={()=>loadRoots(Math.max(0,roots!.offset-roots!.limit))}>{tr("Previous roots")}</button>
            <button disabled={roots.offset+roots.limit>=roots.total} onclick={()=>loadRoots(roots!.offset+roots!.limit)}>{tr("Next roots")}</button>
          {/if}
        {:else}<p>{tr("No destination roots. Add a writable root for")} {label} {tr("in Media Management.")}</p>{/if}
        <button onclick={()=>loadRoots()}>{tr("Reload roots")}</button>
        <label><input type="checkbox" checked={naming} onchange={event=>{
          naming=event.currentTarget.checked;
          folderName=naming?suggestion:owners[0].path.split('/').at(-1)??'';
          reset();
        }} /> {tr("Use configured folder naming")}</label>
        {#if owners.length===1}
          <label>{tr("Destination folder name")}
            <input bind:value={folderName} oninput={()=>{naming=false;reset();}} />
          </label>
        {/if}
        <button disabled={root===null||(owners.length===1&&!folderName.trim())} onclick={plan}>{tr("Preview move")}</button>
      </fieldset>
      {#if locked && !busy}<p>{tr("Finish pending edits before moving folders.")}</p>{/if}
    {/if}
    {#if busy}<p role="status">{tr("Checking folder move…")}</p>{/if}
    {#if error}<p role="alert">{tr(error)}</p>{/if}
    {#if receipt}
      <p>{tr("Move receipt")} <code>{receipt}</code></p>
      <button disabled={busy} onclick={()=>observe(receipt)}>{tr("Refresh receipt")}</button>
    {/if}
    {#if batch}
      <h3>{preview?tr('Move preview'):tr('Folder status')}</h3>
      <ul aria-live="polite">
        {#each batch.items as item (item.owner_id)}
          <li><strong>#{item.owner_id} · {item.phase}</strong> · {item.file_count} {tr("files ·")} {formatBytes(item.bytes)}
            <div>{tr("From")} <code>{item.source||'Unavailable'}</code></div>
            <div>To <code>{item.destination||'Unavailable'}</code></div>
            {#if item.recovery}<p>{tr("Cross-device copy. The destination needs free space for the copy. After publication the original remains at")} <code>{item.recovery}</code>.</p>{/if}
            {#if item.error_code}<strong>{item.error_code==='already_in_folder'
              ? (domain==='tv'?tr('The series is already in this folder.'):tr('The movie is already in this folder.'))
              : item.error_code==='source_destination_or_activity_conflict'
                ? tr('Check both folder paths, existing files and active file operations.')
                : item.error_code}</strong>{/if}
          </li>
        {/each}
      </ul>
      {#if preview}
        {#if ready}
          <p>{tr("This preview expires in 15 minutes. Each folder moves independently once queued.")}</p>
          <label><input type="checkbox" bind:checked={consent} disabled={busy||locked} /> {tr("I confirm all source and destination paths shown above.")}</label>
          <button disabled={busy||locked||!consent} onclick={()=>observe(batch!.id,'submit')}>{tr("Confirm folder move")}</button>
        {:else}<p role="alert">{tr("No folders queued. Resolve the blocked paths, collisions or active file operations, then preview again.")}</p>{/if}
      {:else}
        {#if batch.items.some(i=>i.phase==='preview')}<p role="status">{tr("This preview has not been queued. Generate a new preview before confirming.")}</p>{/if}
        {#if pending}<p role="status">{tr("Watching this receipt. Moving folders cannot be cancelled.")}</p>{/if}
        {#if queued}<button disabled={busy||locked||!!error} onclick={()=>observe(receipt,'cancel')}>{tr("Cancel queued folders")}</button>{/if}
        {#if attention}
          <p role="alert">{tr("Check the source, destination and any recovery location. Preserve existing copies and resolve the conflict before retrying.")}</p>
          <button disabled={busy||locked||!!error} onclick={()=>observe(receipt,'retry')}>{tr("Retry folders needing attention")}</button>
        {/if}
      {/if}
    {/if}
    <h3>{tr("Recent move receipts")}</h3>
    {#if historyError}<p role="alert">{historyError}</p>{/if}
    {#if history.length}
      <label>{tr("Move batch")}
        <select bind:value={selectedReceipt} disabled={busy||loadingHistory}>
          {#each history as id (id)}<option value={id}>{id}</option>{/each}
        </select>
      </label>
      <button disabled={busy||loadingHistory||!selectedReceipt} onclick={()=>observe(selectedReceipt)}>{tr("Open receipt")}</button>
    {:else if !loadingHistory && !historyError}<p>{tr("No recorded moves for")} {label}.</p>{/if}
    <button disabled={busy||loadingHistory} onclick={reloadHistory}>{tr("Reload move history")}</button>
  </section>
</details>

<style>
  section,fieldset { min-width: 0; overflow-wrap: anywhere; }
  label,li {display:block;margin-block:.6rem;}
  select {max-width:100%;}
  code {white-space:pre-wrap;}
</style>
