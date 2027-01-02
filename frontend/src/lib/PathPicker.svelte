<script lang="ts">
  import { listDirectories } from './api';
  import type { FilesystemContents } from './api.generated';
  import { useTranslation } from './i18n';
  const tr = useTranslation();
  let { path, label, files=false, allowFolder, disabled=false, choose }: {
    path:string; label:string; files?:boolean; allowFolder?:boolean; disabled?:boolean; choose:(value:string)=>void;
  } = $props();
  const canPickFolder = $derived(allowFolder ?? !files);

  let dialog: HTMLDialogElement;
  let listing = $state<FilesystemContents|null>(null);
  let loading = $state(false), error = $state('');
  let generation=0;
  async function browse(value:string) {
    const current=++generation;
    if(!dialog.open)dialog.showModal();
    loading=true;
    error='';
    const result=await listDirectories(value||'/',files);
    if(current!==generation||!dialog.open)return;
    loading=false;
    if(result.ok)listing=result.data;
    else error=result.error;
  }
  function select(value:string, isFolder=false){
    if(disabled||loading)return;
    choose(isFolder||!files?value.replace(/\/$/,'')||'/':value);
    dialog.close();
  }
</script>

<button type="button" {disabled} onclick={()=>browse(path)}>{label}</button>
<dialog bind:this={dialog} aria-label={files&&!canPickFolder?tr('Choose a server file'):files?tr('Choose a server file or folder'):tr('Choose a server folder')} onclose={()=>{if(!dialog.open){++generation;listing=null;}}}>
  <header>
    <h3>{label}</h3>
    <button type="button" onclick={()=>dialog.close()}>{tr("Cancel")}</button>
  </header>
  {#if error}<p role="alert">{error}</p>{/if}
  {#if loading}<p role="status">{tr("Loading folder…")}</p>{/if}
  <button type="button" disabled={loading} onclick={()=>browse('/')}>{tr('Filesystem root')}</button>
  {#if listing}
    {@const current=listing}
    <p role="status">{current.path}</p>
    {#if current.parent}<button type="button" disabled={loading} onclick={()=>browse(current.parent!)}>{tr('Parent folder')}</button>{/if}
    {#if canPickFolder}<button type="button" disabled={loading||disabled} onclick={()=>select(current.path,true)}>{tr('Use this folder')}</button>{/if}
    <ul>
      {#each current.directories as folder (folder.path)}
        <li><button type="button" disabled={loading} onclick={()=>browse(folder.path)}>{folder.name}/</button></li>
      {/each}
      {#if files}
        {#each current.files as file (file.path)}
          <li><button type="button" disabled={loading||disabled} onclick={()=>select(file.path)}>{file.name}</button></li>
        {/each}
      {/if}
    </ul>
    {#if !current.directories.length&&(!files||!current.files.length)}<p>{tr('This folder is empty.')}</p>{/if}
  {/if}
</dialog>

<style>
  dialog{width:min(36rem,92vw);max-height:84vh;overflow-wrap:anywhere;border:1px solid #cbd5de;border-radius:.5rem;color:inherit}
  dialog::backdrop{background:#10233588}
  header{display:flex;align-items:center;justify-content:space-between}
  ul{padding:0;list-style:none}
  li button{width:100%;text-align:start;overflow-wrap:anywhere}
</style>
