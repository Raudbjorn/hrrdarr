<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { onMount, untrack, tick } from 'svelte';
  import type { ApiPage, DownloadProcessing, MediaDomain, ProcessingMode, ProcessingPolicy, Provider } from './api.generated';
  import type {SettingsWriteState} from './api';
  import { targetLabel } from './target-label';
  import { canResumeProcessing, processingDiagnostic } from './pathDiagnostics';
  import { scanHash } from './routes';
  import { cancelDownloadProcessing, inheritProcessingPolicy, listDownloadProcessing, processDownloads, saveProcessingPolicy } from './api';

  const tr = useTranslation();
  let { provider, media, currentPolicy, active=true, relatedWrite='idle', onreload, onwrite=()=>{}, ondirty=()=>{} }: {provider:Provider; media:MediaDomain;currentPolicy:ProcessingPolicy|null;active?:boolean;relatedWrite?:SettingsWriteState;onreload:()=>Promise<boolean>;onwrite?:(state:SettingsWriteState)=>void;ondirty?:(dirty:boolean)=>void} = $props();
  const TRANSFER:Record<ProcessingMode,string>={copy:'copy',hardlink:'hardlink',move:'move'};
  let policy:ProcessingPolicy|null = $state(null), rows:ApiPage<DownloadProcessing>|null = $state(null);
  let override=$state<'inherit'|'on'|'off'>('inherit'), mode=$state<ProcessingMode|''>(''), offset = $state(0), dirty = $state(false), stale=$state(false);
  let writeReadback=$state(false);
  let reading = $state(false), saving = $state(false), uncertain = $state(false), error = $state(''), notice = $state('');
  let alive = true, timer:ReturnType<typeof setTimeout>|undefined;
  const locked=$derived(saving||writeReadback||uncertain||relatedWrite!=='idle');
  function fill(value:ProcessingPolicy){policy=value;override=value.enabled_override===null?'inherit':value.enabled_override?'on':'off';mode=value.mode_override??'';dirty=false;stale=false;}
  $effect(()=>{const value=currentPolicy;if(value){if(dirty||uncertain||stale){if(policy && (policy.revision!==value.revision||policy.provider_revision!==value.provider_revision||provider.revision!==policy.provider_revision))stale=true;}else fill(value);}else if(policy)stale=true;});
  $effect(()=>onwrite(saving||writeReadback?'busy':uncertain?'uncertain':'idle'));
  $effect(()=>ondirty(dirty||stale));
  $effect(()=>{if(active){untrack(()=>void read());}else clearTimeout(timer);});
  function poll() { clearTimeout(timer); if(alive && active && !document.hidden && !writeReadback) timer=setTimeout(()=>void read(),5000); }
  // Polling/visibility reads cannot take the explicit readback slot; its owner still may read.
  async function read(ownedReadback=false) {
    if(!alive || !active || reading || saving || document.hidden || (writeReadback && !ownedReadback)) return false;
    reading=true;clearTimeout(timer);
    const records=await listDownloadProcessing(provider.id,media,offset);
    if(!alive)return false;
    reading=false;if(records.ok)rows=records.data;else error=records.error;poll();return records.ok;
  }
  async function reconcile(){
    if(saving||reading||writeReadback||relatedWrite==='busy'||(dirty&&!await confirmAction('Replace the import policy draft with saved settings?')))return;
    // A navigation/settings read owns the same boundary. Do not offer a click that
    // onreload would discard, or let a periodic status read race explicit reconciliation.
    writeReadback=true;clearTimeout(timer);
    if(await onreload() && await read(true)){await tick();if(currentPolicy)fill(currentPolicy);uncertain=false;error='';notice='Saved policy and related settings checked. Review before another action.';}
    else error='Related settings or processing status readback incomplete. Check processing status.';
    writeReadback=false;poll();
  }
  async function mutate(action:'policy'|'retry'|'cancel',row?:DownloadProcessing) {
    if(reading || locked || !policy || action==='policy'&&(stale||!currentPolicy)) return;
    if (action === 'retry' && row?.operation_id && !canResumeProcessing(row)) return;
    // A scan-owned receipt is continued only by a coverage-aware scan, never by singleton retry.
    if (action !== 'policy' && row?.scan_reserved) return;
    saving=true; clearTimeout(timer); error=''; notice='';
    const input={provider_revision:policy.provider_revision,revision:policy.revision,mode:mode||null};
    const result=action==='policy'
      ? override==='inherit'?await inheritProcessingPolicy(provider.id,media,input):await saveProcessingPolicy(provider.id,media,{...input,enabled:override==='on'})
      : action==='retry'
        ? await processDownloads({provider_id:provider.id,provider_revision:row!.operation_id?row!.provider_revision:provider.revision,media_type:media,receipt_ids:[row!.receipt_id]})
        : await cancelDownloadProcessing(row!.receipt_id);
    if(!alive) return;
    saving=false;
    if(result.ok) {writeReadback=true;notice=action==='policy'?'Completed-download policy saved.':action==='retry'?'Processing request accepted.':'Processing cancellation recorded.';if(action==='policy'){dirty=false;stale=false;}const settingsChecked=await onreload();const statusChecked=await read(true);if(!settingsChecked||!statusChecked){uncertain=true;error='Write accepted; related settings or processing status readback incomplete. Check processing status.';}writeReadback=false;poll();}
    else {error=`${result.error}${result.code ? ` (${result.code})` : ''}`;uncertain=result.status===undefined||result.status>=500;if(result.status===409)stale=true;poll();}
  }
  onMount(()=>{alive=true;void read();const visible=()=>{clearTimeout(timer);if(!document.hidden)void read();};document.addEventListener('visibilitychange',visible);return()=>{alive=false;clearTimeout(timer);document.removeEventListener('visibilitychange',visible);onwrite('idle');ondirty(false);};});
</script>
<svelte:window onbeforeunload={event=>{if(dirty||saving||uncertain){event.preventDefault();event.returnValue='';}}} />

<section class="surface" aria-labelledby="processing-heading">
  <h2 id="processing-heading">Completed downloads</h2>
  <p>{tr("Import confirmed")} {media==='tv'?tr('TV'):'movie'} {tr("downloads from")} {provider.name}{tr(". Enabled processing uses download refreshes to find completed downloads. For remote clients or folders that use a different path here, open Remote path mappings in Providers and map its download directory for this library.")}</p>
  <p>{tr("Copy and hardlink keep the downloaded files. Replacements keep the previous file in a private recovery location; shared TV files stay in place.")}</p>
  {#if reading}<p role="status">{tr("Reading processing status…")}</p>{/if}
  {#if saving}<p role="status">{tr("Saving processing request…")}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if uncertain}<p role="alert">{tr("The request may have committed. Check processing status before another action.")}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  <button disabled={reading||saving||writeReadback||relatedWrite==='busy'} onclick={reconcile}>{tr("Check processing status")}</button>
  {#if !currentPolicy}<p role="alert">No current policy is available for this provider scope. Retained drafts cannot grant import authority.</p>{/if}
  {#if stale}<p role="alert">{tr("Saved settings changed. Your draft is retained; check processing status before saving.")}</p>{/if}
  {#if currentPolicy}<p>{tr("Import choice:")} {currentPolicy.enabled_override===null?tr('Use domain setting'):currentPolicy.enabled_override?tr('Explicitly on'):'Explicitly off'}{tr(". Desired imports:")} {currentPolicy.desired_enabled?'on':'off'}{tr(". Effective imports:")} {currentPolicy.enabled?'on':'off'}.</p>
    {#if currentPolicy.observation_suppressed}<p role="status">{tr("Automatic observation suppressed by schedule deletion. Use automatic schedule to restore it.")}</p>{:else if !currentPolicy.observation_enabled}<p role="status">{tr("Automatic observation disabled.")} {currentPolicy.enabled?tr('Manual refresh can process eligible confirmed downloads.'):''}</p>{/if}
  {/if}
  {#if policy}
    <form onsubmit={event=>{event.preventDefault();void mutate('policy');}} oninput={()=>dirty=true}>
      <fieldset disabled={reading||locked}>
        <legend>{media==='tv'?tr('TV'):tr('Movie')} {tr("import policy")}</legend>
        <label>{tr("Completed-download imports")}<select aria-label={tr("Completed-download imports")} bind:value={override}><option value="inherit">{tr("Use domain setting")}</option><option value="on">{tr("Explicitly on")}</option><option value="off">Explicitly off</option></select></label>
        <label>{tr("Import transfer")}<select aria-label={tr("Import transfer")} bind:value={mode}><option value="">{tr("Use default")}{policy.mode_override===null?` (${TRANSFER[policy.mode]})`:''}</option><option value="copy">{tr("Copy")}</option><option value="hardlink">{tr("Hardlink")}</option>{#if policy.move_supported}<option value="move">{tr("Move")}</option>{/if}</select></label>
        <p>{policy.move_supported?tr('By default, a completed Usenet download is moved into the library when it is in the folder hrrdarr named for it. Files elsewhere are copied, and those in a watch folder are linked or copied.'):'The default is set in Media management under Import policy. A torrent keeps seeding with either Copy or Hardlink.'} {tr("When a file cannot be linked or moved, it is copied. Disabling processing stops new imports; already-started operations continue recovery.")}</p>
        <button aria-keyshortcuts="Control+s Meta+s" disabled={stale || override==='on' && (!provider.enabled||!provider.settings[media])}>{tr("Save import policy")}</button><p>{dirty?tr('Unsaved changes. '):''}{tr("Choose “Use domain setting” and save to reset this override, retaining the transfer mode.")}</p>
      </fieldset>
    </form>
    {#if policy.provider_revision!==provider.revision}<p role="alert">{tr("The saved policy uses an older provider revision. Review and save it for the current provider.")}</p>{/if}
  {/if}
  <h3>{tr("Import processing")}</h3>
  <svelte:boundary>
  {#if rows}
    <p>{rows.total} processing records for {media}.</p>
    <ul>{#each rows.items as row (row.receipt_id)}
      {@const diagnostic = processingDiagnostic(row)}
      {@const label = targetLabel(row.target, row.target_name)}
      <li><strong>{label}: {row.status}</strong>
        <p>{tr("Preflight attempts:")} {row.preflight_attempts} {tr("this round,")} {row.total_preflight_attempts} {tr("total. Provider revision")} {row.provider_revision}.<small>{tr("Receipt")} {row.receipt_id}</small></p>
        {#if row.operation_id}<p>{tr("Import")} {row.operation_id}: {row.import_phase??tr('Awaiting status')}{row.import_mode?` (${TRANSFER[row.import_mode]})`:''}</p>{/if}
        {#if row.resume_requested}<p role="status">{tr("Resume requested; waiting for an import worker. The same operation will continue.")}</p>{/if}
        {#if row.retirement_state==='quarantined' && row.recycle_state==='complete'}<p>{tr("Previous file moved to the recycle bin. Recycle bin cleanup removes it after the configured retention.")}</p>
        {:else if row.retirement_state==='quarantined' && row.recycle_state==='retained'}<p role="alert">{tr("Previous file could not be moved to the recycle bin. It is retained in a private recovery location and is not automatically deleted; check the recycle bin health.")}</p>
        {:else if row.retirement_state==='quarantined' && row.recycle_state}<p>Moving the previous file to the recycle bin is pending. Its bytes are retained.</p>
        {:else if row.retirement_state==='quarantined'}<p>{tr("Previous file retained in a private recovery location. Recovery bytes are not automatically deleted.")}</p>
        {:else if row.retirement_state==='shared_retained'}<p>{tr("Previous file retained because other episodes still use it.")}</p>
        {:else if row.retirement_state==='pending'}<p>Previous file retirement is pending. Original or recovery bytes are retained.</p>{/if}
        {#if row.error_code && row.status !== 'imported' && row.import_phase !== 'complete'}<p role="alert">{row.error_code}{row.reasons.filter(reason=>!reason.startsWith('hc021_')).length?`: ${row.reasons.filter(reason=>!reason.startsWith('hc021_')).join(', ')}`:''}</p>{/if}
        {#if diagnostic}<p role={row.recovery_required ? 'alert' : 'status'}>{diagnostic}</p>{/if}
        {#if row.scan_command_id}<p>{row.scan_reserved ? tr('Owned by downloaded-folder scan') : tr('Last read by downloaded-folder scan')} <a href={scanHash(media,row.scan_command_id)}>{tr("Open scan")}</a></p>{/if}
        {#if row.scan_reserved}
          {#if row.status==='blocked'||row.status==='cancelled'}<p role="status">{tr("A downloaded-folder scan holds this download's coverage. Retry is not offered here; open the scan and use “Scan remaining files” after the missing files are in place.")}</p>{/if}
        {:else}
          {#if row.status==='blocked'||row.status==='cancelled'}<button disabled={reading||locked||!currentPolicy?.enabled} aria-label={tr('Retry import of {0}', { 0: label })} onclick={()=>mutate('retry',row)}>{tr("Retry import")}</button>{/if}
          {#if canResumeProcessing(row)}
            <button disabled={reading||locked} aria-label={tr('Resume import of {0}', { 0: label })} onclick={()=>mutate('retry',row)}>{tr("Resume import")}</button>
            {#if row.import_phase==='preview'||row.import_phase==='staging'}
              <button disabled={reading||locked} aria-label={tr('Cancel import of {0}', { 0: label })} onclick={()=>mutate('cancel',row)}>{tr("Cancel import")}</button>
              <p>{tr("Cancellation is possible only before staging starts. If stage creation failed before writing any files, resuming checks the download again.")}</p>
            {:else}<p>{tr("Resume continues the same recorded import operation.")}</p>{/if}
          {/if}
          {#if !row.operation_id && (row.status==='queued'||row.status==='checking')}<button disabled={reading||locked} aria-label={tr('Cancel import of {0}', { 0: label })} onclick={()=>mutate('cancel',row)}>{tr("Cancel import")}</button>{/if}
        {/if}
      </li>
    {:else}<li>{tr("No processing records. Eligible confirmed completed submissions appear here after observation; inherited defaults need no per-client opt-in.")}</li>{/each}</ul>
    <div class="actions"><button disabled={reading||saving||offset===0} onclick={()=>{offset=Math.max(0,offset-25);void read();}}>{tr("Previous imports")}</button><button disabled={reading||saving||offset+25>=rows.total} onclick={()=>{offset+=25;void read();}}>{tr("Next imports")}</button></div>
  {/if}
  {#snippet failed(_,reset)}
    <p role="alert">{tr("Import processing records could not be displayed.")}</p>
    <button disabled={reading||locked} onclick={async()=>{if(await read())reset();}}>{tr("Reload processing records")}</button>
  {/snippet}
  </svelte:boundary>
</section>

<style>
  small{display:block;color:var(--muted, #485f72)}.surface{background:white;border:1px solid #cbd5de;padding:1.25rem;margin:1rem 0}.surface h2{margin-top:0}fieldset{display:grid;gap:.8rem;border:1px solid #cbd5de;padding:1rem;min-width:0;margin-top:1rem}li{margin:1rem 0;overflow-wrap:anywhere}li p{margin:.4rem 0}[role=alert]{color:var(--danger, #a12637)}a{color:var(--link, #245ba8)}.actions{display:flex;gap:.5rem;flex-wrap:wrap}@media(max-width:700px){.surface{padding:1rem}}
</style>
