<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import PathPicker from './PathPicker.svelte';
  import {onMount} from 'svelte';
  import type {MediaDomain,MediaManagement} from './api.generated';
  import {getImportPolicy,updateImportPolicy,type ExtendedImportPolicy,type SettingsWriteState} from './api';
  import {DEFAULT_CHMOD_FOLDER,FILE_DATE_CHOICES,importPolicyUpdate,MIN_FREE_SPACE_MIB,MAX_FREE_SPACE_MIB,type ImportPolicyDraft} from './import-policy-draft';

  const tr = useTranslation();

  let domain=$state<MediaDomain>('tv'),saved=$state<ExtendedImportPolicy|null>(null);
  let draft=$state<ImportPolicyDraft>({skip_free_space_check_when_importing:false,minimum_free_space_mib:MIN_FREE_SPACE_MIB,download_client_working_folders:'',unmonitor_deleted_files:false,use_hardlinks:true,import_extra_files:false,extra_file_extensions:'srt',set_permissions_linux:false,chmod_folder:DEFAULT_CHMOD_FOLDER,chown_group:'',file_date:'none'});
  let write=$state<SettingsWriteState>('idle'),loading=$state(false),stale=$state(false),dirty=$state(false),error=$state(''),notice=$state('');
  const busy=$derived(write==='busy'),uncertain=$derived(write==='uncertain');
  let alive=true,epoch=0;
  let management=$state<MediaManagement>();

  function fill(policy:ExtendedImportPolicy) {
    saved=policy;
    management=policy.media_management;
    draft={skip_free_space_check_when_importing:policy.skip_free_space_check_when_importing,minimum_free_space_mib:policy.minimum_free_space_mib,download_client_working_folders:policy.download_client_working_folders,unmonitor_deleted_files:policy.unmonitor_deleted_files??false,use_hardlinks:policy.use_hardlinks,import_extra_files:policy.import_extra_files,extra_file_extensions:policy.extra_file_extensions,set_permissions_linux:policy.set_permissions_linux??false,chmod_folder:policy.chmod_folder??DEFAULT_CHMOD_FOLDER,chown_group:policy.chown_group??'',file_date:policy.file_date??'none'};
    dirty=false;stale=false;write='idle';
  }
  async function load() {
    if(busy||loading)return;
    loading=true;error='';notice='';
    const version=++epoch,scope=domain,result=await getImportPolicy(scope);
    if(!alive||version!==epoch)return;
    loading=false;
    if(!result.ok){error=result.error;return;}
    if(result.data?.media_type!==scope){stale=true;error='The saved policy response does not match this media type. Reload before editing.';return;}
    fill(result.data);notice='Saved import policy loaded.';
  }
  async function change(next:MediaDomain) {
    if(next===domain||busy||loading||uncertain||dirty&&!await confirmAction('Discard unsaved import policy changes?'))return;
    domain=next;saved=null;dirty=false;stale=false;notice='';await load();
  }
  async function save() {
    if(!saved||busy||loading||uncertain||stale)return;
    const input=importPolicyUpdate(saved.revision,draft,domain);
    if(!input.ok){error=input.error;return;}
    write='busy';error='';notice='';
    const version=++epoch,scope=domain,result=await updateImportPolicy(scope,{...input.data,media_management:management});
    if(!alive||version!==epoch)return;
    if(!result.ok){write=result.status===undefined||result.status>=500?'uncertain':'idle';stale=result.status===409;error=result.error;return;}
    if(result.data?.media_type!==scope){write='uncertain';error='The save response does not match this media type. Reload the saved policy to check the write.';return;}
    fill(result.data);notice='Import policy saved.';
  }
  onMount(()=>{void load();return()=>{alive=false;++epoch;};});
</script>
<svelte:window onbeforeunload={event=>{if(dirty||write!=='idle'){event.preventDefault();event.returnValue='';}}}/>
<section aria-label={tr("Import policy")}>
  <h2>{tr("Import policy")}</h2>
  <nav aria-label={tr("Import policy media")}><button disabled={busy||loading||uncertain} aria-pressed={domain==='tv'} onclick={()=>change('tv')}>{tr("TV")}</button><button disabled={busy||loading||uncertain} aria-pressed={domain==='movies'} onclick={()=>change('movies')}>{tr("Movies")}</button></nav>
  <p>{tr("These settings apply to every import: completed downloads, downloaded-folder scans and manual imports. A file is refused when the library’s disk would keep less than the minimum free space, or when it is inside a folder that a download client is still working in.")}</p>
  {#if loading}<p role="status">{tr("Loading import policy…")}</p>{/if}
  {#if busy}<p role="status">{tr("Saving import policy…")}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if uncertain||stale}<p role="alert">{uncertain?tr('Write outcome unknown.'):tr('Import policy changed in another request.')} {tr("Your draft is retained. Reload saved policy before another write.")}</p>{/if}
  <button disabled={busy||loading} onclick={async ()=>{if(!dirty||await confirmAction('Replace this draft with the saved import policy?'))void load();}}>{tr("Reload import policy")}</button>
  <form onsubmit={event=>{event.preventDefault();void save();}} oninput={()=>dirty=true} onchange={()=>dirty=true}>
    <fieldset disabled={!saved||busy||loading||uncertain||stale}>
      <legend>{domain==='tv'?tr('TV'):tr('Movie')} {tr("import settings")}</legend>
      <label class="check"><input type="checkbox" bind:checked={draft.unmonitor_deleted_files}/>{tr("Unmonitor deleted")} {domain === 'tv' ? 'episodes' : 'movies'}</label>
      <label class="check"><input type="checkbox" bind:checked={draft.use_hardlinks} aria-describedby="import-hardlink-hint"/>{tr("Use hardlinks instead of copy")}</label>
      <p id="import-hardlink-hint">A completed torrent is linked into the library, so it takes no extra space while it seeds. It is copied when a link is not possible, for example across filesystems. Usenet downloads are moved out of the folder hrrdarr named for them, and copied from anywhere else. A Usenet watch folder follows this setting as a torrent does. A download client can have its own setting under Activity.</p>
      <label class="check"><input type="checkbox" bind:checked={draft.import_extra_files} aria-describedby="import-extras-hint"/>{tr("Import extra files")}</label>
      <p id="import-extras-hint">{tr("Subtitles and other files with the video’s name are imported with it and renamed to match. So are the files in a Subs folder beside a single video. Language tags such as .en or .forced are kept.")}</p>
      <label>{tr("Extra file extensions")}<input type="text" bind:value={draft.extra_file_extensions} disabled={!draft.import_extra_files} aria-describedby="import-extensions-hint"/></label>
      <p id="import-extensions-hint">{tr("Separate extensions with commas, for example srt,sub,idx. Video extensions are not allowed. An empty list restores srt.")}</p>
      <label class="check"><input type="checkbox" bind:checked={draft.skip_free_space_check_when_importing}/>{tr("Skip free-space check when importing")}</label>
      <label>{tr("Minimum free space (MiB)")}<input type="number" required min={MIN_FREE_SPACE_MIB} max={MAX_FREE_SPACE_MIB} step="1" bind:value={draft.minimum_free_space_mib} aria-describedby="import-space-hint"/></label>
      <p id="import-space-hint">{tr("One MiB is 1,048,576 bytes. The minimum is retained when skipping the check.")}</p>
      <label>{tr("Download-client working folder prefixes")}<textarea rows="2" bind:value={draft.download_client_working_folders} aria-describedby="import-folders-hint"></textarea></label>
      <p id="import-folders-hint">Separate case-sensitive literal folder-name prefixes with |. Whitespace and empty segments between separators are preserved. Leaving the entire field empty restores _UNPACK_|_FAILED_. Maximum 4096 UTF-8 bytes.</p>
      <label>{tr("Change file date")}<select bind:value={draft.file_date} aria-describedby="import-file-date-hint">
        {#each FILE_DATE_CHOICES[domain] as option (option.value)}<option value={option.value}>{option.label}</option>{/each}
      </select></label>
      <p id="import-file-date-hint">{tr("Rewrite the imported file’s modification time from")} {domain==='tv'?'its episode air date':'its cinema or release date'} {tr("when available.")}</p>
      <label class="check"><input type="checkbox" bind:checked={draft.set_permissions_linux} aria-describedby="import-perms-hint"/>{tr("Set permissions (Linux / POSIX)")}</label>
      <p id="import-perms-hint">{tr("Apply octal folder/file permissions and optional group ownership after importing media on POSIX filesystems.")}</p>
      <label>{tr("chmod folder")}<input type="text" maxlength="64" bind:value={draft.chmod_folder} disabled={!draft.set_permissions_linux} aria-describedby="import-chmod-hint"/></label>
      <p id="import-chmod-hint">{tr("3- or 4-digit octal mode applied to imported folders (files drop execute bits), for example 755 or 0775.")}</p>
      <label>{tr("chown group")}<input type="text" maxlength="256" bind:value={draft.chown_group} disabled={!draft.set_permissions_linux} aria-describedby="import-chown-hint"/></label>
      <p id="import-chown-hint">{tr("Optional POSIX group name or numeric GID. Leave blank to keep the service’s default group.")}</p>
      {#if saved && management}
        <label class="check"><input type="checkbox" bind:checked={management.enable_media_info}/>{tr("Analyse video files")}</label>
        <p>{tr("Read video details for quality detection during rescans and for completed download names. Download scans still check duration and audio for safety.")}</p>
        {#if management.scope.media_type==='tv'}
          <label class="check"><input type="checkbox" bind:checked={management.scope.skip_free_space_check_when_grabbing}/>Skip free-space check when grabbing</label>
          <label>{tr("Rejected extensions")}<input maxlength="1024" bind:value={management.scope.user_rejected_extensions}/></label>
          <p>{tr("Separate extensions with commas. Applies to indexers that reject the custom extension list.")}</p>
          <label>{tr("Episode title required")}<select bind:value={management.scope.episode_title_required}>
            <option value="always">{tr("Always")}</option><option value="bulk_season_releases">{tr("Bulk season releases only")}</option><option value="never">{tr("Never")}</option>
          </select></label>
          <p>{tr("Wait up to 48 hours after airing for missing titles when the naming format uses them.")}</p>
          <label>{tr("Season pack upgrade")}<select bind:value={management.scope.season_pack_upgrade}>
            <option value="all">{tr("All episodes")}</option><option value="threshold">{tr("Minimum percentage")}</option><option value="any">{tr("Any episode")}</option>
          </select></label>
          {#if management.scope.season_pack_upgrade==='threshold'}
            <label>{tr("Season pack upgrade threshold (%)")}<input type="number" min="0" max="100" step="0.01" required bind:value={management.scope.season_pack_upgrade_threshold}/></label>
          {/if}
        {/if}
        <fieldset>
          <legend>{tr("Folder management and custom import scripts")}</legend>
          <p class="muted">{tr("These preferences are validated and saved across native and V3 APIs. Runtime folder creation/cleanup, post-refresh rescans, automatic movie folder renames, and script execution are tracked separately until backend runtime wiring lands.")}</p>
          <label class="check"><input type="checkbox" bind:checked={management.create_empty_folders}/>{tr("Create empty")} {domain==='tv'?'series':'movie'} folders</label>
          <label class="check"><input type="checkbox" bind:checked={management.delete_empty_folders}/>{tr("Delete empty folders")}</label>
          {#if management.scope.media_type==='movies'}
            <label class="check"><input type="checkbox" bind:checked={management.scope.auto_rename_folders}/>{tr("Automatically rename movie folders")}</label>
          {/if}
          <label>{tr("Rescan after refresh")}<select bind:value={management.rescan_after_refresh}>
            <option value="always">{tr("Always")}</option><option value="after_manual">{tr("After manual refresh")}</option><option value="never">{tr("Never")}</option>
          </select></label>
          <label class="check"><input type="checkbox" bind:checked={management.use_script_import}/>{tr("Import with a script")}</label>
          <label>{tr("Absolute import script path")}<input maxlength="4096" required={management.use_script_import} bind:value={management.script_import_path}/></label>
          <PathPicker label={tr('Browse import scripts')} path={management.script_import_path} files disabled={!saved||busy||loading||uncertain||stale} choose={value=>{if(management){management.script_import_path=value;dirty=true;}}} />
        </fieldset>
      {/if}
      <button aria-keyshortcuts="Control+s Meta+s">{tr("Save import policy")}</button>
    </fieldset>
  </form>
</section>
<style>
  section{margin-top:1.5rem}fieldset{display:grid;gap:.8rem;margin-top:1rem;border:1px solid #cbd5de;padding:1rem;min-width:0}.check{display:flex;align-items:center;gap:.6rem}.check input{width:auto}fieldset p{margin:0;font-size:.9rem}textarea{width:100%;box-sizing:border-box}
</style>
