<script lang="ts">
  import { useTranslation } from './i18n';
  import PathPicker from './PathPicker.svelte';
  import {onMount,untrack} from 'svelte';
  import { confirmNewRoot, freeSpace } from './root-usage';
  import {checkRootPage, matchesRoot} from './root-readback';
  import {ROOT_FOLDER_PAGE_SIZE, createRootFolder, getQualityProfile, getRootFolder, getTitleFolder, listRootFolders, listQualityProfiles, libraryDirectoryType} from './api';
  import {chooseProfile, folderName} from './setup-draft';
  import {chooseRoot, lastRoot, rootContaining} from './library-root';
  import type {MediaDomain,RootFolder,ApiPage,QualityProfilePage} from './api.generated';
  import type {Provider,TvMetadataLanguage} from './api.generated';
  import type {AddOptions} from './add-options';
  import {listProviders,tvMetadataSource} from './api';
  import {indexerScope,isIndexer} from './provider-draft';
  import {SERIES_TYPES} from './import-list-draft';

  const tr = useTranslation();

  let {domain, options=$bindable(), collectionRoot, memberAdd=false, disabled, title, year=null, externalId, preferredRoot, preferredProfile, path=$bindable(), rootId=$bindable(), profileId=$bindable(), monitored=$bindable(), createFolder=$bindable(), openSearch=$bindable(), rootLocked=$bindable()}:{
    options:AddOptions;
    domain:MediaDomain; collectionRoot?:number|null; memberAdd?:boolean; disabled:boolean; title:string; year?:number|null; externalId?:number; preferredRoot?:number; preferredProfile?:number; path:string; rootId:number|null; profileId:number|null;
    monitored:boolean; createFolder:boolean; openSearch:boolean; rootLocked:boolean;
  }=$props();
  let roots=$state<ApiPage<RootFolder>|null>(null), chosen=$state<RootFolder|null>(null);
  let profiles=$state<QualityProfilePage|null>(null), newRoot=$state('');
  let languages=$state<TvMetadataLanguage[]>([]), languageError=$state('');
  let indexers=$state<Provider[]>([]), indexerStatus=$state('');
  async function loadLanguages(){
    const result=await tvMetadataSource(null);
    if(result.ok)languages=result.data.languages??[];
    else languageError=result.error;
  }
  onMount(()=>{if(domain==='tv')void loadLanguages();});
  const searching=$derived(monitored && (options.missing || options.cutoff));
  $effect(()=>{
    if(!searching)return;
    let active=true;
    async function readIndexers(){
      if(typeof globalThis.crypto?.randomUUID!=='function'){
        indexerStatus='Automatic search requires HTTPS or localhost. Clear the search options to add without searching.';
        return;
      }
      indexerStatus='Reading indexers…';
      for(let offset=0;active;){
        const result=await listProviders(offset);
        if(!active)return;
        if(!result.ok){indexerStatus=result.error;return;}
        const {items,total}=result.data;
        indexers.push(...items.filter(p=>{
          if(!p.enabled || !isIndexer(p))return false;
          const scope=indexerScope(p,domain);
          return scope && scope.enable_automatic_search!==false;
        }));
        offset+=items.length;
        if(!items.length || offset>=total)break;
      }
      indexerStatus=indexers.length?'':'Enable automatic search on an indexer first.';
      if (!indexers.length) options.indexer = null;
      else if (options.indexer === null) options.indexer = 'all';
    }
    indexers=[];
    options.indexer=null;
    void readIndexers();
    return ()=>{active=false;};
  });
  let rootError=$state(''), profileError=$state(''), check=$state(''), reading=$state(false), checking=$state(false);
  let saving=$state(false), uncertain=$state(false);
  // The parent remounts this form for every title, so the first value is the only one.
  let folder=$state(untrack(()=>folderName(title,year)));
  // Unassigned can be chosen, but never happens by itself while a profile exists.
  let profileTouched=false;
  // No root and not catalog only means nothing is chosen yet; the required select then blocks adding.
  let catalogOnly=$state(false), replacedRoot=$state('');
  let monitorTouched=false;
  let profileRequest=0, rootStatus=$state('');
  const current=$derived(roots?.items.find(r=>r.id===rootId)??chosen);
  const containing=$derived(catalogOnly?rootContaining(path,roots?.items??[]):null);
  const noRoots=$derived(!!roots && !roots.total && !chosen);
  function selectRoot(root:RootFolder) {
    // Moving between roots keeps an untouched suggestion; an edited path is the user's own.
    const suggested=!!folder && (!path || (!!current && path===join(current,folder)));
    chosen=root; rootId=root.id; catalogOnly=false; createFolder=false; check=replacedRoot='';
    if (!monitorTouched) monitored=true;
    if (suggested) {path=join(root,folder);createFolder=true;return;}
    if (!path.startsWith(root.path+'/')) path=root.path.replace(/\/$/,'')+'/';
  }
  function selectCatalogOnly() {
    if (current && (path===join(current,folder) || path===join(current,''))) path='';
    chosen=null; rootId=null; catalogOnly=true; createFolder=false; check=replacedRoot='';
    // Nothing can be imported until the folder exists, so searching for it is opt-in.
    if (!monitorTouched) monitored=false;
  }
  function chooseDestination(value:string) {
    if (value==='catalog') {selectCatalogOnly();return;}
    const root=roots?.items.find(r=>r.id===Number(value))??(chosen?.id===Number(value)?chosen:undefined);
    if (root) selectRoot(root);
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
    if(!await confirmNewRoot(domain,newRoot)){saving=rootLocked=false;return;}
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
  // The saved folder format decides the name; until it answers, and for a nested format, it is Title (Year).
  async function applyFormat() {
    const named=await getTitleFolder(domain,title,year,externalId);
    if (!alive || !named.ok || !named.data.folder) return;
    const untouched=!!current && !!folder && path===join(current,folder);
    folder=named.data.folder;
    if (untouched) path=join(current!,folder);
  }
  // A default fills only what is still untouched when its reads finish.
  const undecided=()=>alive && rootId===null && !catalogOnly && !path;
  async function savedRoot(id:number|null|undefined) {
    if (!id) return null;
    const listed=roots?.items.find(r=>r.id===id);
    if (listed) return listed;
    const saved=await getRootFolder(domain,id);
    return saved.ok?saved.data:null;
  }
  // The last root used here, then the saved default, then the first one that works.
  async function applyRoot() {
    if (!roots || !undecided()) return;
    // A collection policy is explicit. Show its root even if the user must fix access.
    const policyRoot=await savedRoot(collectionRoot);
    if (policyRoot && undecided()) {selectRoot(policyRoot);return;}
    const wanted=(await Promise.all([savedRoot(lastRoot(domain)),savedRoot(preferredRoot)])).filter(root=>root!==null);
    const root=chooseRoot(roots.items,wanted);
    if (!root || !undecided()) return;
    selectRoot(root);
    if (wanted[0] && wanted[0].id!==root.id) replacedRoot=wanted[0].path;
  }
  async function readRoots(offset=0) {
    await loadRoots(offset);
    await applyRoot();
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
  onMount(()=>{void readRoots();void applyFormat();void applyProfile();return()=>{alive=false;};});
</script>

{#snippet addRoot()}
  <details open={noRoots}>
    <summary>{tr("Add a library root")}</summary>
    <label>{tr("Library root path")}<input bind:value={newRoot} oninput={()=>rootStatus=''} maxlength="4096" disabled={uncertain} placeholder="/library" /></label>
    <PathPicker label={tr('Browse library root folders')} path={newRoot} disabled={disabled||saving||uncertain} choose={value=>{newRoot=value;rootStatus='';}} />
    <button aria-keyshortcuts="Control+s Meta+s" type="button" disabled={!newRoot.trim()||uncertain||reading} onclick={saveRoot}>{tr("Save library root")}</button>
  </details>
{/snippet}
<fieldset disabled={disabled||saving}>
  <legend>{tr("Destination")}</legend>
  {#if noRoots}
    <p role="note">{tr("No library root exists yet. Add the folder that holds your")} {domain==='tv'?'series':'movies'} so finished downloads can be imported.</p>
    {@render addRoot()}
  {/if}
  <label>{tr("Library root")}
    <select value={rootId??(catalogOnly?'catalog':'')} required disabled={uncertain} onchange={e=>chooseDestination(e.currentTarget.value)}>
      <option value="" disabled>{reading?tr('Reading library roots…'):noRoots?tr('Add a library root first'):tr('Choose a library root')}</option>
      {#if chosen && !roots?.items.some(r=>r.id===chosen?.id)}<option value={chosen.id}>{chosen.path}</option>{/if}
      {#each roots?.items??[] as root (root.id)}{@const free=freeSpace(root)}<option value={root.id}>{root.path}{free&&` · ${free}`}</option>{/each}
      <option value="catalog">Catalog only · no folder check, no imports</option>
    </select>
  </label>
  {#if replacedRoot}<p role="note">{replacedRoot} {tr("is unavailable or read-only, so another root is selected.")}</p>{/if}
  {#if reading}<p role="status">{tr("Reading library roots…")}</p>{/if}
  {#if rootError}<p role="alert">{rootError}</p>{#if !uncertain}<button type="button" onclick={()=>readRoots(roots?.offset)}>{tr("Retry roots")}</button>{/if}{/if}
  {#if rootStatus}<p role="status">{rootStatus}</p>{/if}
  {#if uncertain}
    <p role="alert">Root save outcome unknown. Check the saved roots before another write.</p>
    <button type="button" disabled={reading} onclick={()=>loadRoots()}>{tr("Check saved roots")}</button>
  {/if}
  {#if !uncertain && roots && roots.total>roots.limit}
    <div class="actions"><button type="button" disabled={reading||!roots.offset} onclick={()=>loadRoots(Math.max(0,roots!.offset-roots!.limit))}>{tr("Previous roots")}</button>
    <button type="button" disabled={reading||roots.offset+roots.limit>=roots.total} onclick={()=>loadRoots(roots!.offset+roots!.limit)}>{tr("Next roots")}</button></div>
  {/if}
  {#if !noRoots}{@render addRoot()}{/if}
  {#if current||catalogOnly||path}
    <label>{tr("Existing library directory")}<input bind:value={path} required maxlength="4096" oninput={()=>check=''} placeholder="/library/title" /></label>
    <PathPicker label={tr('Browse library folders')} path={path} disabled={disabled||saving} choose={value=>{path=value;check='';}} />
  {/if}
  {#if current}
    {#if current.accessible===false||current.writable===false}<p role="alert">{tr("The selected root is inaccessible or read-only. Check its mount and permissions.")}</p>{/if}
    <label><input type="checkbox" bind:checked={createFolder} />{tr("Create folder if missing")}</label>
    <p class="muted">{tr("Choose a folder under this root. Creation makes only the final directory, never missing parents.")}</p>
    <button type="button" disabled={checking||!path} onclick={checkFolder}>{tr("Check folder")}</button>
    {#if check}<p role="status">{check}</p>{/if}
  {:else if catalogOnly}
    <p class="muted">{tr("Catalog only records the path without checking it or creating a folder. The title is listed, but finished downloads cannot be imported until that folder exists. It starts unmonitored, so automatic searches skip it.")}</p>
    {#if containing}<p role="note">{tr("This path is inside the library root")} {containing.path}. <button type="button" onclick={()=>selectRoot(containing!)}>{tr("Use this root")}</button></p>{/if}
  {/if}
</fieldset>
<fieldset disabled={disabled||rootLocked}>
  <legend>{tr("Acquisition")}</legend>
  <label>{tr("Quality profile for new title")}<select bind:value={profileId} onchange={()=>profileTouched=true}>
    <option value={null}>{tr("Unassigned")}</option>
    {#if profileId!==null && !profiles?.items.some(p=>p.id===profileId)}<option value={profileId}>{tr("Profile")} {profileId}</option>{/if}
    {#each profiles?.items??[] as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
  </select></label>
  {#if profileError}<p role="alert">{profileError}</p><button type="button" onclick={retryProfiles}>{tr("Retry profiles")}</button>{/if}
  {#if profiles && profiles.total>profiles.limit}
    <div class="actions"><button type="button" disabled={!profiles.offset} onclick={()=>loadProfiles(Math.max(0,profiles!.offset-profiles!.limit))}>{tr("Previous profiles")}</button>
    <button type="button" disabled={profiles.offset+profiles.limit>=profiles.total} onclick={()=>loadProfiles(profiles!.offset+profiles!.limit)}>{tr("Next profiles")}</button></div>
  {/if}
  {#if monitored && profileId===null && profiles}<p role="note">{profiles.total?tr('Without a quality profile this title is monitored, but every release for it is rejected.'):'No quality profile exists yet. Create one under Settings → Profiles; until then every release for this title is rejected.'}</p>{/if}
  {#if monitored && catalogOnly}<p role="note">{tr("Automatic searches can download this title, but nothing can be imported until its folder exists.")}</p>{/if}
  <label><input type="checkbox" bind:checked={monitored} onchange={()=>monitorTouched=true} />{tr("Monitor new title")}</label>
  <label><input type="checkbox" bind:checked={openSearch} />Open release search after adding{domain==='tv'?' for the first missing episode':''}</label>
  {#if domain==='tv'}
    <label>{tr("Series type")}<select aria-label={tr("Series type")} bind:value={options.seriesType}>
      {#each SERIES_TYPES as type}<option value={type.value}>{type.label}</option>{/each}
    </select></label>
    <label><input type="checkbox" bind:checked={options.seasonFolder}/>{tr("Use season folders")}</label>
    <p class="muted">{tr("Automatic imports and Rename use season folders only when a season folder format is set.")}</p>
    <label>{tr("Metadata language")}<select aria-label={tr("Metadata language")} bind:value={options.language}>
      <option value="">{tr("Use server default")}</option>
      {#each languages as language}<option value={language.code}>{language.name}</option>{/each}
    </select></label>
    {#if languageError}<p role="alert">{languageError}</p>{/if}
  {/if}
  {#if !memberAdd}
    <label><input type="checkbox" disabled={!monitored} checked={monitored && options.missing} onchange={e=>options.missing=e.currentTarget.checked}/>{tr("Start search for missing")} {domain==='tv'?'episodes':'movie'}</label>
    {#if domain==='tv'}
      <label><input type="checkbox" disabled={!monitored} checked={monitored && options.cutoff} onchange={e=>options.cutoff=e.currentTarget.checked}/>{tr("Search for cutoff unmet episodes")}</label>
    {/if}
    {#if searching}
      <label>{tr("Automatic search indexer")}<select aria-label={tr("Automatic search indexer")} required bind:value={options.indexer}>
        <option value={null} disabled>{tr("Choose an indexer")}</option>
        {#if indexers.length}<option value="all">{tr("All enabled indexers")}</option>{/if}
        {#each indexers as indexer (indexer.id)}<option value={indexer}>{indexer.name}</option>{/each}
      </select></label>
      <p role="status">{indexerStatus}</p>
      <p>{tr("Automatic searches may download releases immediately, before any existing files are scanned. They bypass availability and delay rules.")}</p>
    {/if}
  {/if}
</fieldset>
<style>
  fieldset{min-width:0;display:grid;gap:.75rem;padding:1rem;border:1px solid #cbd5de;margin:0}
  legend,summary{font-weight:650}summary{cursor:pointer}details[open] summary{margin-bottom:.65rem}
  details button{margin-top:.5rem}p{margin:0;font-size:.92rem} [role=alert]{color:var(--danger, #932336)}
</style>
