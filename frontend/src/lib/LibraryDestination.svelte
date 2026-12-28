<script lang="ts">
  import {onMount,untrack} from 'svelte';
  import {checkRootPage, matchesRoot} from './root-readback';
  import {ROOT_FOLDER_PAGE_SIZE, createRootFolder, getQualityProfile, getRootFolder, getTitleFolder, listRootFolders, listQualityProfiles, libraryDirectoryType} from './api';
  import {chooseProfile, folderName} from './setup-draft';
  import type {MediaDomain,RootFolder,ApiPage,QualityProfilePage} from './api.generated';

  let {domain, disabled, title, year=null, preferredRoot, preferredProfile, path=$bindable(), rootId=$bindable(), profileId=$bindable(), monitored=$bindable(), createFolder=$bindable(), openSearch=$bindable(), rootLocked=$bindable()}:{
    domain:MediaDomain; disabled:boolean; title:string; year?:number|null; preferredRoot?:number; preferredProfile?:number; path:string; rootId:number|null; profileId:number|null;
    monitored:boolean; createFolder:boolean; openSearch:boolean; rootLocked:boolean;
  }=$props();
  let roots=$state<ApiPage<RootFolder>|null>(null), chosen=$state<RootFolder|null>(null);
  let profiles=$state<QualityProfilePage|null>(null), newRoot=$state('');
  let rootError=$state(''), profileError=$state(''), check=$state(''), reading=$state(false), checking=$state(false);
  let saving=$state(false), uncertain=$state(false);
  // The parent remounts this form for every title, so the first value is the only one.
  let folder=$state(untrack(()=>folderName(title,year)));
  // Unassigned can be chosen, but never happens by itself while a profile exists.
  let profileTouched=false;
  let profileRequest=0, rootStatus=$state('');
  const current=$derived(roots?.items.find(r=>r.id===rootId)??chosen);
  function selectRoot(root:RootFolder|null) {
    // Moving between roots keeps an untouched suggestion; an edited path is the user's own.
    const suggested=!!folder && !!current && path===join(current,folder);
    chosen=root; rootId=root?.id??null; createFolder=false; check='';
    if (root && suggested) {path=join(root,folder);createFolder=true;return;}
    if (root && !path.startsWith(root.path+'/')) path=root.path.replace(/\/$/,'')+'/';
  }
  async function loadRoots(offset=0) {
    if(reading)return;
    reading=true;rootError='';
    const result=await listRootFolders(domain,offset,uncertain?newRoot.trim():undefined);
    reading=false;
    if(!result.ok){rootError=result.error;return;}
    if(uncertain) {
      const match=checkRootPage(result.data,domain,newRoot,ROOT_FOLDER_PAGE_SIZE);
      if(match==='incomplete'){
        rootStatus='';
        rootError='Incomplete root lookup. Check again before saving.';
        return;
      }
      uncertain=false;
      rootLocked=false;
      if(match==='absent'){
        rootStatus='No matching saved root. Review the path before saving again.';
      }else{
        selectRoot(match);
        newRoot='';
        rootStatus='Matching library root selected.';
      }
      return;
    }
    roots=result.data;
  }
  async function saveRoot(){
    if(disabled||reading||saving||uncertain||!newRoot.trim())return;
    saving=true;rootLocked=true;rootError=rootStatus='';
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
    const request=++profileRequest;
    profileError='';
    const result=await listQualityProfiles(domain,offset);
    if(request!==profileRequest)return;
    if(result.ok)profiles=result.data;else profileError=result.error;
  }
  async function checkFolder(){
    const requested=path;
    checking=true;
    const result=await libraryDirectoryType(requested);
    checking=false;
    if(requested!==path)return;
    check=result.ok&&result.data.type==='folder'?'Folder found. The server will check the selected root when adding.':'Could not confirm an existing folder. Check the path and permissions.';
  }
  // The parent's fields outlive this form: a late default must not land in the next title's.
  let alive=true;
  const join=(root:RootFolder,name:string)=>root.path.replace(/\/$/,'')+'/'+name;
  // The saved folder format decides the name; until it answers, and without one, it is Title (Year).
  async function applyFormat() {
    const named=await getTitleFolder(domain,title,year);
    if (!alive || !named.ok || !named.data.folder) return;
    const untouched=!!current && !!folder && path===join(current,folder);
    folder=named.data.folder;
    if (untouched) path=join(current!,folder);
  }
  // Saved defaults fill only what is still untouched when their reads finish.
  async function applyDefaults() {
    if (preferredRoot===undefined || rootId!==null || path) return;
    const root=await getRootFolder(domain,preferredRoot);
    if (!alive || !root.ok || rootId!==null || path) return;
    chosen=root.data; rootId=root.data.id; check='';
    path=folder?join(root.data,folder):root.data.path.replace(/\/$/,'')+'/';
    createFolder=!!folder;
  }
  async function applyProfile() {
    // Set before the list loads, so a quick submit cannot miss it; drop it if it was since deleted.
    if (profileId===null && preferredProfile!==undefined) profileId=preferredProfile;
    await loadProfiles();
    if (!alive) return;
    if (preferredProfile!==undefined && profileId===preferredProfile && !profiles?.items.some(p=>p.id===preferredProfile)) {
      const saved=await getQualityProfile(domain,preferredProfile);
      if (alive && !saved.ok && saved.status===404 && profileId===preferredProfile) profileId=null;
    }
    fallbackProfile();
  }
  function fallbackProfile() {
    if (alive && profileId===null && !profileTouched && profiles) profileId=chooseProfile(profiles.items);
  }
  async function retryProfiles() {
    await loadProfiles();
    fallbackProfile();
  }
  onMount(()=>{void loadRoots();void applyFormat();void applyDefaults();void applyProfile();return()=>{alive=false;};});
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
    <button type="button" disabled={reading} onclick={()=>loadRoots()}>Check saved roots</button>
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
  <label>Quality profile for new title<select bind:value={profileId} onchange={()=>profileTouched=true}>
    <option value={null}>Unassigned</option>
    {#if profileId!==null && !profiles?.items.some(p=>p.id===profileId)}<option value={profileId}>Profile {profileId}</option>{/if}
    {#each profiles?.items??[] as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
  </select></label>
  {#if profileError}<p role="alert">{profileError}</p><button type="button" onclick={retryProfiles}>Retry profiles</button>{/if}
  {#if profiles && profiles.total>profiles.limit}
    <div class="actions"><button type="button" disabled={!profiles.offset} onclick={()=>loadProfiles(Math.max(0,profiles!.offset-profiles!.limit))}>Previous profiles</button>
    <button type="button" disabled={profiles.offset+profiles.limit>=profiles.total} onclick={()=>loadProfiles(profiles!.offset+profiles!.limit)}>Next profiles</button></div>
  {/if}
  {#if monitored && profileId===null && profiles}<p role="note">{profiles.total?'Without a quality profile this title is monitored, but every release for it is rejected.':'No quality profile exists yet. Create one under Settings → Profiles; until then every release for this title is rejected.'}</p>{/if}
  <label><input type="checkbox" bind:checked={monitored} />Monitor new title</label>
  <label><input type="checkbox" bind:checked={openSearch} />Open release search after adding{domain==='tv'?' for the first missing episode':''}</label>
  <p class="muted">Adding never submits a download. Choose how to search and grab after reviewing the title.</p>
</fieldset>
<style>
  fieldset{min-width:0;display:grid;gap:.75rem;padding:1rem;border:1px solid #cbd5de;margin:0}
  legend,summary{font-weight:650}summary{cursor:pointer}details[open] summary{margin-bottom:.65rem}
  details button{margin-top:.5rem}p{margin:0;font-size:.92rem} [role=alert]{color:var(--danger, #932336)}
</style>
