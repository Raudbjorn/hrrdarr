<script lang="ts">
  import {onMount} from 'svelte';
  import {checkRootPage, matchesRoot, type RootCursor} from './root-readback';
  import {ROOT_FOLDER_PAGE_SIZE, createRootFolder, listRootFolders, listQualityProfiles, libraryDirectoryType} from './api';
  import type {MediaDomain,RootFolder,ApiPage,QualityProfilePage} from './api.generated';

  let {domain, disabled, path=$bindable(), rootId=$bindable(), profileId=$bindable(), monitored=$bindable(), createFolder=$bindable(), openSearch=$bindable(), rootLocked=$bindable()}:{
    domain:MediaDomain; disabled:boolean; path:string; rootId:number|null; profileId:number|null;
    monitored:boolean; createFolder:boolean; openSearch:boolean; rootLocked:boolean;
  }=$props();
  let roots=$state<ApiPage<RootFolder>|null>(null), chosen=$state<RootFolder|null>(null);
  let profiles=$state<QualityProfilePage|null>(null), newRoot=$state('');
  let rootError=$state(''), profileError=$state(''), check=$state(''), reading=$state(false), checking=$state(false);
  let saving=$state(false), uncertain=$state(false);
  let cursor=$state<RootCursor>(), rootStatus=$state('');
  const current=$derived(roots?.items.find(r=>r.id===rootId)??chosen);
  function selectRoot(root:RootFolder|null) {
    chosen=root; rootId=root?.id??null; createFolder=false; check='';
    if (root && !path.startsWith(root.path+'/')) path=root.path.replace(/\/$/,'')+'/';
  }
  async function loadRoots(offset=0) {
    if(reading)return;
    reading=true;rootError='';
    const result=await listRootFolders(domain,offset);
    reading=false;
    if(!result.ok){rootError=result.error;return;}
    if(uncertain) {
      const resultPage=checkRootPage(result.data,domain,newRoot,ROOT_FOLDER_PAGE_SIZE,cursor);
      cursor=undefined;
      if(resultPage.kind==='incomplete'){
        rootStatus='';
        rootError='Root list changed or incomplete. Check again from the first page.';
        return;
      }
      if(resultPage.kind==='more'){
        cursor=resultPage.next;
        rootStatus=`Checked ${cursor.offset} of ${cursor.total} saved roots.`;
        return;
      }
      uncertain=false;
      rootLocked=false;
      if(resultPage.kind==='found'){
        selectRoot(resultPage.root);
        newRoot='';
        rootStatus='Matching library root selected.';
      }else{
        rootStatus='No matching saved root. Review the path before saving again.';
      }
    }
    roots=result.data;
  }
  async function saveRoot(){
    if(disabled||reading||saving||uncertain||!newRoot.trim())return;
    saving=true;rootLocked=true;rootError=rootStatus='';cursor=undefined;
    const result=await createRootFolder(domain,newRoot.trim());
    saving=false;
    if(!result.ok){
      uncertain=result.status===undefined||result.status===408||result.status>=500;
      rootLocked=uncertain;rootError=result.error;return;
    }
    if(!matchesRoot(result.data,domain,newRoot)){uncertain=true;return;}
    rootLocked=false;selectRoot(result.data);newRoot='';await loadRoots();
  }
  async function loadProfiles(offset=0){
    profileError='';
    const result=await listQualityProfiles(domain,offset);
    if(result.ok)profiles=result.data;else profileError=result.error;
  }
  async function checkFolder(){
    const requested=path;
    checking=true;
    const result=await libraryDirectoryType(requested);
    checking=false;
    if(requested!==path)return;
    check=!result.ok?result.error:result.data.type==='folder'?'Folder found. The server will check the selected root when adding.':'This path is a file. Choose a directory.';
  }
  onMount(()=>{void loadRoots();void loadProfiles();});
</script>

<fieldset disabled={disabled||saving}>
  <legend>Destination</legend>
  <label>Library root
    <select value={rootId??''} disabled={reading||uncertain} onchange={e=>selectRoot(roots?.items.find(r=>r.id===Number(e.currentTarget.value))??null)}>
      <option value="">Catalog only · no folder check</option>
      {#if chosen && !roots?.items.some(r=>r.id===chosen?.id)}<option value={chosen.id}>{chosen.path}</option>{/if}
      {#each roots?.items??[] as root (root.id)}<option value={root.id}>{root.path}</option>{/each}
    </select>
  </label>
  {#if reading}<p role="status">Reading library roots…</p>{/if}
  {#if rootError}<p role="alert">{rootError}</p>{#if !uncertain}<button type="button" onclick={()=>loadRoots(roots?.offset)}>Retry roots</button>{/if}{/if}
  {#if rootStatus}<p role="status">{rootStatus}</p>{/if}
  {#if uncertain}
    <p role="alert">Root save outcome unknown. Check the saved roots before another write.</p>
    <button type="button" disabled={reading} onclick={()=>loadRoots(cursor?.offset)}>{cursor?'Check next root page':'Check saved roots'}</button>
  {/if}
  {#if !uncertain && roots && roots.total>roots.limit}
    <div class="actions"><button type="button" disabled={reading||!roots.offset} onclick={()=>loadRoots(Math.max(0,roots!.offset-roots!.limit))}>Previous roots</button>
    <button type="button" disabled={reading||roots.offset+roots.limit>=roots.total} onclick={()=>loadRoots(roots!.offset+roots!.limit)}>Next roots</button></div>
  {/if}
  <details open={!!roots&&!roots.total}>
    <summary>Add a library root</summary>
    <label>Library root path<input bind:value={newRoot} oninput={()=>rootStatus=''} maxlength="4096" disabled={uncertain} placeholder="/library" /></label>
    <button type="button" disabled={!newRoot.trim()||uncertain||reading} onclick={saveRoot}>Save library root</button>
  </details>
  <label>Existing library directory<input bind:value={path} required maxlength="4096" oninput={()=>check=''} placeholder="/library/title" /></label>
  {#if current}
    {#if current.accessible===false||current.writable===false}<p role="alert">The selected root is inaccessible or read-only. Check its mount and permissions.</p>{/if}
    <label><input type="checkbox" bind:checked={createFolder} />Create folder if missing</label>
    <p class="muted">Choose a folder under this root. Creation makes only the final directory, never missing parents.</p>
    <button type="button" disabled={checking||!path} onclick={checkFolder}>Check folder</button>
    {#if check}<p role="status">{check}</p>{/if}
  {:else}
    <p class="muted">Catalog only: the path is recorded without creating or checking a folder. Select a root to validate it for imports.</p>
  {/if}
</fieldset>
<fieldset disabled={disabled||rootLocked}>
  <legend>Acquisition</legend>
  <label>Quality profile for new title<select bind:value={profileId}>
    <option value={null}>Unassigned</option>
    {#if profileId!==null && !profiles?.items.some(p=>p.id===profileId)}<option value={profileId}>Profile {profileId}</option>{/if}
    {#each profiles?.items??[] as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
  </select></label>
  {#if profileError}<p role="alert">{profileError}</p><button type="button" onclick={()=>loadProfiles()}>Retry profiles</button>{/if}
  {#if profiles && profiles.total>profiles.limit}
    <div class="actions"><button type="button" disabled={!profiles.offset} onclick={()=>loadProfiles(Math.max(0,profiles!.offset-profiles!.limit))}>Previous profiles</button>
    <button type="button" disabled={profiles.offset+profiles.limit>=profiles.total} onclick={()=>loadProfiles(profiles!.offset+profiles!.limit)}>Next profiles</button></div>
  {/if}
  <label><input type="checkbox" bind:checked={monitored} />Monitor new title</label>
  <label><input type="checkbox" bind:checked={openSearch} />Open release search after adding{domain==='tv'?' for the first missing episode':''}</label>
  <p class="muted">Adding never submits a download. Choose how to search and grab after reviewing the title.</p>
</fieldset>
<style>
  fieldset{min-width:0;display:grid;gap:.75rem;padding:1rem;border:1px solid #cbd5de;margin:0}
  legend,summary{font-weight:650}summary{cursor:pointer}details[open] summary{margin-bottom:.65rem}
  details button{margin-top:.5rem}p{margin:0;font-size:.92rem} [role=alert]{color:#932336}
</style>
