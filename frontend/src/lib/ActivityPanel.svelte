<script lang="ts">
  import { useTranslation } from './i18n';
  import { refreshProblem, staleWarning } from './queue-refresh';
  import { formatSeconds } from './instant';
  import { reason, statusLabel } from './download-status';
  import TransferProgress from './TransferProgress.svelte';
  import { onMount, untrack } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import ClientActions from './ClientActions.svelte';
  import type { ClientControlInput, ClientControlResult, QueueObservation } from './api.generated';
  import { controlDownload, type Result } from './api';
  import DownloadProcessingPanel from './DownloadProcessingPanel.svelte';
  import QueueOverview from './QueueOverview.svelte';
  import SavedViews from './SavedViews.svelte';
  import SearchActivityPanel from './SearchActivityPanel.svelte';
  import type { ApiPage, Command, CommandStatus, CompletedDownloadHandling, ProcessingPolicy, MediaDomain, Provider, QueueSnapshot, RefreshSchedule, RefreshTarget } from './api.generated';
  import type {SettingsWriteState} from './api';
  import {isDownloadClient} from './provider-draft';
  import {formatPageRange} from './pagination';
  import {providerLabel, targetLabel} from './target-label';
  import {readDownloadHandling,saveCompletedDownloadHandling,inheritRefreshSchedule, listCommands, getCommand, createCommand, cancelCommand, deleteCommand, listRefreshSchedules, saveRefreshSchedule, deleteRefreshSchedule, getQueueSnapshot, listProviders, getProvider } from './api';

  const tr = useTranslation();
  let {active=true,relatedWrite='idle',providerVersion=0,onwrite=()=>{},request=null,onnavigate=()=>{}}:{request?:{domain:MediaDomain;nonce:number}|null;onnavigate?:(nonce:number,accepted:boolean)=>void;active?:boolean;relatedWrite?:SettingsWriteState;providerVersion?:number;onwrite?:(state:SettingsWriteState)=>void}=$props();
  let settings=$state<Partial<Record<MediaDomain,CompletedDownloadHandling>>>({}),policies=$state<Partial<Record<MediaDomain,ProcessingPolicy>>>({});
  let master=$state<CompletedDownloadHandling|null>(null),masterEnabled=$state(true),masterDirty=$state(false),masterStale=$state(false),scheduleStale=$state(false),scheduleProviderRevision=$state<number|null>(null);
  let childWrite=$state<SettingsWriteState>('idle'),childDirty=$state(false),providerMissing=$state(false);
  $effect(()=>onwrite(mutating||writeReadback?'busy':uncertain?'uncertain':childWrite));
  let seenProviderVersion=-1;
  $effect(()=>{const next=providerVersion,shown=active;untrack(()=>{if(next!==seenProviderVersion){seenProviderVersion=next;++version;}if(shown)void read();else clearTimeout(timer);});});
  function keepDrafts(){return !locked && (!(masterDirty||scheduleDirty||childDirty)||window.confirm('Discard unsaved completed-download and schedule changes for this selection?'));}
  function masterBaseline(){master=settings[media]??null;if(master)masterEnabled=master.enabled;masterDirty=false;masterStale=false;}
  async function reloadSettings(){if(mutating||reading||relatedWrite==='busy'||childWrite==='busy')return false;if((masterDirty||scheduleDirty)&&!window.confirm('Replace unsaved domain and schedule settings with saved values?'))return false;return read(true,true);}
  async function saveMaster(){
    if(locked||reading||!master||masterStale)return;
    mutating=true;clearTimeout(timer);error='';notice='';
    const result=await saveCompletedDownloadHandling(media,{enabled:masterEnabled,revision:master.revision});
    mutating=false;if(!alive)return;
    if(result.ok){master=result.data;settings={...settings,[media]:result.data};masterDirty=false;notice='Completed-download domain setting saved.';writeReadback=true;if(!await read(false,false)){uncertain=true;error='Write accepted; related readback failed. Reload activity.';}writeReadback=false;}
    else{error=`${result.error}${result.code?` (${result.code})`:''}`;uncertain=result.status===undefined||result.status>=500;masterStale=result.status===409;schedulePoll();}
  }
  let commands: ApiPage<Command> | null = $state(null), selectedCommand: Command | null = $state(null), providers: ApiPage<Provider> | null = $state(null), provider: Provider | null = $state(null);
  let mediaFilter = $state(''), statusFilter = $state(''), commandOffset = $state(0), media: MediaDomain = $state('tv'), queueOffset = $state(0);
  let schedules: RefreshSchedule[] = $state([]), snapshot: QueueSnapshot | null = $state(null), snapshotMessage = $state('Select a download client and media scope.');
  let scheduleRevision: number | null = $state(null), scheduleReady = $state(false), scheduleEnabled = $state(false), interval = $state(300), scheduleDirty = $state(false);
  let writeReadback=$state(false);
  let reading = $state(false), mutating = $state(false), uncertain = $state(false), error = $state(''), readError = $state(''), notice = $state(''), confirmDelete = $state<'command' | 'schedule' | null>(null);
  const locked=$derived(mutating||writeReadback||uncertain||relatedWrite!=='idle'||childWrite!=='idle');
  let alive = true, version = 0, timer: ReturnType<typeof setTimeout> | undefined, settingsRead = false;
  const target: RefreshTarget | null = $derived.by(() => provider ? {provider_id:provider.id,media_type:media} : null);
  const currentSchedule = $derived.by(() => schedules.find(item => item.target.provider_id === provider?.id && item.target.media_type === media));
  const canRefresh = $derived.by(() => !!provider && !providerMissing && provider.enabled && isDownloadClient(provider) && !!provider.settings[media]);
  const commandTarget=(command:Command|RefreshSchedule)=>`${providerLabel(command.provider_name,'client')} · ${command.target.media_type==='tv'?'TV':'Movies'}`;
  const terminal = (command: Command) => ['succeeded','failed','cancelled'].includes(command.status);
  const date = (seconds: number | null) => seconds === null ? 'Not recorded' : formatSeconds(seconds);
  function schedulePoll() {clearTimeout(timer); if (alive && active && !document.hidden) timer = setTimeout(() => void read(), 5000);}
  function editSchedule() {scheduleRevision = currentSchedule?.revision ?? null; scheduleEnabled = currentSchedule?.requested_enabled ?? currentSchedule?.enabled ?? false; interval = currentSchedule?.interval_seconds ?? 300; scheduleDirty = false; scheduleStale=false; scheduleProviderRevision=provider?.revision??null; scheduleReady = true; confirmDelete = null;}
  // A child policy write owns the readback slot; only its onreload (owned) may read until it settles.
  // A deferred read re-arms the poll: a failed child write never calls onreload to restart it, and a failed
  // related (provider) write never bumps providerVersion, so neither would otherwise restart polling.
  async function read(reconcile = false, resetSchedule = false, owned = false) {
    // Reset before any early return so changeScope never sees the previous domain's readback.
    settingsRead = false;
    if (!alive || !active || document.hidden || reading || mutating) return false;
    if (relatedWrite==='busy' || (childWrite==='busy' && !owned)) {schedulePoll(); return false;}
    const token = version; reading = true; clearTimeout(timer); readError = ''; let failed = false;
    const history = await listCommands({limit:25,offset:commandOffset,...(mediaFilter ? {media_type:mediaFilter as MediaDomain} : {}),...(statusFilter ? {status:statusFilter as CommandStatus} : {})});
    if (!alive || token !== version || document.hidden) {reading = false; schedulePoll(); return false;}
    if (history.ok) commands = history.data; else {readError = history.error; failed = true;}
    const [saved,available] = await Promise.all([readDownloadHandling(provider?.id),listProviders(providers?.offset??0)]);
    if (!alive || token !== version || document.hidden) {reading=false;schedulePoll();return false;}
    if(available.ok)providers=available.data;else{readError+=` ${available.error}`;failed=true;}
    if(saved.ok){
      settingsRead=true;
      settings=saved.data.settings;schedules=saved.data.schedules;policies=saved.data.policies;
      if(provider){providerMissing=saved.data.provider===null;if(saved.data.provider)provider=saved.data.provider;}
      if(masterDirty||masterStale||uncertain){if(master && master.revision!==settings[media]?.revision)masterStale=true;}else masterBaseline();
      if(scheduleDirty||scheduleStale||uncertain){if(scheduleRevision!==(currentSchedule?.revision??null)||scheduleProviderRevision!==provider?.revision)scheduleStale=true;}else if(provider)editSchedule();
    }else{readError += ` ${saved.error}`;failed=true;}
    if (selectedCommand) {
      const detail = await getCommand(selectedCommand.id);
      if (!alive || token !== version || document.hidden) {reading = false; schedulePoll(); return false;}
      if (detail.ok) selectedCommand = detail.data; else if (detail.status === 404) selectedCommand = null; else {readError += ` ${detail.error}`; failed = true;}
    }
    if (target) {
      const observed = await getQueueSnapshot(target, queueOffset);
      if (!alive || token !== version || document.hidden) {reading = false; schedulePoll(); return false;}
      if (observed.ok) {snapshot = observed.data; snapshotMessage = '';}
      else {snapshot = null; snapshotMessage = observed.status === 404 ? 'No successful snapshot yet. Download contents are unknown.' : observed.error; if (observed.status !== 404) failed = true;}
    }
    if(resetSchedule && saved.ok){masterBaseline();if(provider)editSchedule();}
    reading = false;
    if (reconcile && !failed) {uncertain = false; error = ''; notice = 'Readback complete. Inspect the recorded state before issuing another request.';}
    schedulePoll();return !failed;
  }
  async function loadProviders(offset = 0) {
    if (reading || mutating) return;
    const token = ++version; reading = true; clearTimeout(timer); const result = await listProviders(offset);
    if (!alive || token !== version || document.hidden) {reading = false; return;}
    reading = false; if (result.ok) providers = result.data; else readError = result.error; schedulePoll();
  }
  async function chooseProvider(id: string, domain: MediaDomain = media) {
    if (reading || !keepDrafts()) return;
    const token = ++version; reading = true; clearTimeout(timer); const result = await getProvider(id);
    if (!alive || token !== version || document.hidden) {reading = false; return;}
    reading = false; error = ''; notice = ''; confirmDelete = null; scheduleReady = false; snapshot = null; queueOffset = 0;
    // Policies are keyed by media only; drop the previous client's so they cannot seed this client's form.
    if (result.ok) {policies={};provider = result.data;providerMissing=false; media = domain; masterDirty=false;masterStale=false;scheduleDirty=false;scheduleStale=false;childDirty=false; await read(false, true);} else {readError = result.error; schedulePoll();}
  }
  // A failed settings readback leaves no baseline for the new domain: drop the previous domain's master so it cannot be shown or submitted; the next poll restores it. Other read failures surface through readError.
  async function changeScope(next:MediaDomain):Promise<'declined'|'failed'|'opened'> {if(reading||!keepDrafts())return 'declined';media=next;masterDirty=false;masterStale=false;scheduleDirty=false;scheduleStale=false;childDirty=false;++version; snapshot = null; queueOffset = 0; scheduleReady = false; confirmDelete = null; await read(false,true);if(settingsRead)return 'opened';master=null;return 'failed';}
  let navigationSeen=$state<number|null>(null),navigationNotice=$state('');
  $effect(()=>{
    const next=request,shown=active,busy=reading||mutating||writeReadback||relatedWrite==='busy'||childWrite==='busy',blocked=uncertain||relatedWrite==='uncertain'||childWrite==='uncertain';
    if(!shown||!next||next.nonce===navigationSeen)return;
    if(busy){navigationNotice=`Waiting to open ${next.domain} completed-download settings until current work finishes.`;return;}
    navigationSeen=next.nonce;
    untrack(()=>{
      if(blocked){navigationNotice='Settings navigation refused: resolve the unknown write outcome, then request navigation again.';onnavigate(next.nonce,false);return;}
      void changeScope(next.domain).then(outcome=>{navigationNotice=outcome==='opened'?`Opened ${next.domain} completed-download settings.`:outcome==='failed'?`Switched to ${next.domain} completed-download settings, but readback failed. Reload activity before editing.`:'Settings navigation declined; previous domain and drafts retained.';onnavigate(next.nonce,outcome==='opened');if(outcome!=='declined'&&active)document.getElementById('cdh-heading')?.focus();});
    });
  });
  const commandStatuses=['queued','running','retry_wait','succeeded','failed','cancelled'] satisfies CommandStatus[];
  function commandView(raw:unknown){
    const value=raw as {media?:string;status?:string}|null;
    if(!value || value.media!==mediaFilter || typeof value.status!=='string' ||
       (value.status!=='' && !commandStatuses.some(status=>status===value.status)))return null;
    return {media:mediaFilter,status:value.status};
  }
  function restoreCommandView(status:string){statusFilter=status;void filters();}
  async function filters() {++version; commandOffset = 0; selectedCommand = null; confirmDelete = null; await read();}
  async function inspect(command: Command) {if (reading || mutating) return; selectedCommand = command; confirmDelete = null; await read();}
  // Both tables can show the same receipt. A reread, filter or navigation must not
  // unlock that receipt on the same observation, even if the POST reply was lost.
  const attempts = new SvelteMap<string, Result<ClientControlResult> | null>();
  // A refused action keeps its explanation when the next listing replaces the row.
  const refusals = new SvelteMap<string, string>();
  const storageKey = (receipt: string) => `hrrdarr:client-control:${receipt}`;
  function attemptFor(receipt: string | null, command: string | null): Result<ClientControlResult> | null | undefined {
    if (!receipt || !command) return;
    const key = `${receipt}:${command}`;
    if (attempts.has(key)) return attempts.get(key);
    try {
      if (sessionStorage.getItem(storageKey(receipt)) === command)
        return { ok: false, error: 'No acknowledgement was saved for this request.' };
    } catch { /* Tab storage is optional; the server also fences each receipt and command. */ }
  }
  async function control(receipt: string, input: ClientControlInput) {
    if (!active || reading || locked || attemptFor(receipt, input.command_id) !== undefined) return;
    const key = `${receipt}:${input.command_id}`;
    mutating = true;
    clearTimeout(timer);
    notice = error = '';
    attempts.set(key, null);
    refusals.delete(receipt);
    try { sessionStorage.setItem(storageKey(receipt), input.command_id); }
    catch { notice = 'This tab cannot save the pending action across a page reload.'; }
    const result = await controlDownload(receipt, input);
    attempts.set(key, result);
    if (result.ok || (result.status !== undefined && result.status >= 400 && result.status < 500)) {
      if (!result.ok) refusals.set(receipt, result.code === 'command_conflict'
        ? 'The download changed in the meantime. Nothing was sent to the client. Check the row, then try again.' : result.error);
      try { sessionStorage.removeItem(storageKey(receipt)); }
      catch { /* A retained marker only blocks the old observation. */ }
    }
    mutating = false;
    schedulePoll();
  }
  async function mutate(action: 'refresh' | 'cancel' | 'deleteCommand' | 'saveSchedule' | 'deleteSchedule' | 'inheritSchedule',
      scope?: Pick<QueueSnapshot, 'target' | 'provider_revision'>) {
    if (reading || locked) return;
    if (action === 'refresh' && !scope && (!target || !provider || !canRefresh)) return;
    if ((action === 'cancel' || action === 'deleteCommand') && !selectedCommand) return;
    if ((action === 'saveSchedule' || action === 'deleteSchedule' || action === 'inheritSchedule') && (!target || !provider || !scheduleReady || scheduleStale || providerMissing)) return;
    if(action==='inheritSchedule'&&scheduleDirty&&!window.confirm('Replace this schedule draft with the automatic 60-second schedule?'))return;
    const token = version; mutating = true; clearTimeout(timer); error = ''; notice = '';
    const result = action === 'refresh' ? await createCommand({
      name: 'refresh_downloads', target: scope?.target ?? target!,
      provider_revision: scope?.provider_revision ?? provider!.revision, priority: 'normal'
    }) : action === 'cancel' ? await cancelCommand(selectedCommand!.id) : action === 'deleteCommand' ? await deleteCommand(selectedCommand!.id) : action === 'saveSchedule' ? await saveRefreshSchedule({target:target!,revision:scheduleRevision,provider_revision:scheduleProviderRevision!,enabled:scheduleEnabled,interval_seconds:interval}) : action==='inheritSchedule'?await inheritRefreshSchedule({target:target!,revision:scheduleRevision,provider_revision:scheduleProviderRevision!}):await deleteRefreshSchedule({target:target!,revision:scheduleRevision!});
    if (!alive || token !== version) {mutating = false; return;}
    mutating = false; confirmDelete = null;
    if (!result.ok) {
      error = `${result.error}${result.code ? ` (${result.code})` : ''}`;
      uncertain = result.status === undefined || result.status >= 500;
      if (uncertain) {
        error += ' The request may have committed. Reload activity to inspect saved state before another action.';
        mediaFilter = ''; statusFilter = ''; commandOffset = 0;
      }
      if (action === 'saveSchedule' || action === 'deleteSchedule' || action === 'inheritSchedule') scheduleReady = false;
      if (result.status === 409 && (!scope || (scope.target.provider_id === provider?.id && scope.target.media_type === media))) scheduleStale = true;
    }
    else {
      notice = action === 'refresh' ? 'Refresh command accepted. Enabled import policies can process confirmed completed downloads.' : action === 'cancel' ? 'Command cancellation recorded. No download was cancelled.' : action === 'deleteCommand' ? 'Terminal command history deleted. Downloads and media were not deleted.' : action === 'saveSchedule' ? 'Refresh schedule saved.' : action==='inheritSchedule'?'Automatic schedule restored.':'Automatic observation suppressed. Existing imports remain.';
      if (action === 'refresh' || action === 'cancel') selectedCommand = result.data as Command;
      if (action === 'deleteCommand') selectedCommand = null;
      if (action === 'saveSchedule' || action==='inheritSchedule') {const updated = result.data as RefreshSchedule; scheduleRevision = updated.revision; scheduleDirty = false;}
      if (action === 'deleteSchedule') {scheduleRevision = null; scheduleReady = false;scheduleDirty=false;}
    }
    if(result.ok){writeReadback=true;if(!await read(false,false)){uncertain=true;error='Write accepted; related settings readback failed. Reload activity.';}writeReadback=false;}else schedulePoll();
  }
  onMount(() => {
    alive = true; void loadProviders().then(() => read());
    const visibility = () => {clearTimeout(timer); if (!document.hidden && active) void read();};
    document.addEventListener('visibilitychange',visibility);
    return () => {alive = false; ++version; clearTimeout(timer); document.removeEventListener('visibilitychange',visibility);};
  });
</script>
<svelte:window onbeforeunload={event=>{if(masterDirty||scheduleDirty||childDirty||mutating||uncertain||childWrite!=='idle'){event.preventDefault();event.returnValue='';}}} />
<section aria-labelledby="activity-heading" aria-busy={reading||mutating||writeReadback||childWrite==='busy'||relatedWrite==='busy'}>
  {#if relatedWrite!=='idle'}<p role="alert">Provider changes have a pending or unknown outcome. Resolve them in Providers before another settings write.</p>{/if}
  {#if uncertain}<p role="alert">{tr("The request may have committed. Related writes remain blocked until a complete readback. Reload activity to inspect saved settings.")}</p>{/if}
  {#if providerMissing}<p role="alert">{tr("Selected provider was removed. Retained drafts cannot be saved; select another provider after reviewing them.")}</p>{/if}
  {#if navigationNotice}<p role="status">{navigationNotice}</p>{/if}
  <div class="heading"><div><h1 id="activity-heading">{tr("Activity")}</h1><p>{tr("Download observations, refresh schedules and completed-download imports. Only confirmed submissions with an enabled import policy can be processed automatically.")}</p></div><button disabled={reading || mutating} onclick={reloadSettings}>{tr("Reload activity")}</button></div>
  {#if reading}<p role="status">{tr("Reading activity…")}</p>{/if}{#if mutating}<p role="status">{tr("Saving request…")}</p>{/if}{#if error}<p class="error" role="alert">{tr(error)}</p>{/if}{#if readError}<p class="error" role="alert">{readError}</p>{/if}{#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#snippet clientControls(source: QueueSnapshot, item: QueueObservation, client: string, busy: boolean)}
    <ClientActions snapshot={source} {item} {client} disabled={busy || reading || locked}
      attempt={attemptFor(item.receipt_id, source.command_id)} oncontrol={control}
      refused={item.receipt_id ? refusals.get(item.receipt_id) : undefined}
      ondismiss={() => { if (item.receipt_id) refusals.delete(item.receipt_id); }} />
  {/snippet}
  {#if active}
    <QueueOverview {schedules} {providerVersion} {clientControls} disabled={reading || locked} onrefresh={scope => mutate('refresh', scope)} />
  {/if}
  <SearchActivityPanel {active} />
  <section class="surface" aria-labelledby="cdh-heading"><h2 id="cdh-heading" tabindex="-1">{tr("Completed-download handling")}</h2>
    <label>{tr("Completed-download media")}<select value={media} disabled={reading||locked} onchange={event=>{const el=event.currentTarget;void changeScope(el.value as MediaDomain).then(()=>el.value=media);}}><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option></select></label>
    {#if settings[media]}{@const current=settings[media]!}<p>{current.defined?tr('Explicitly defined'):tr('Default setting (not explicitly defined)')}. {current.locally_edited?tr('Native choice saved.'):tr('No native edit recorded.')} {tr("Desired domain imports:")} {current.enabled?'on':'off'}.</p><p>{current.effective_scopes} {tr("effective import scopes;")} {current.observation_disabled_scopes} {tr("with automatic observation disabled.")}</p>
      {#if current.reconciliation_pending}<p role="alert">{tr("Automatic coverage incomplete:")} {current.reconciliation_reason==='schedule_limit'?'refresh schedule capacity reached.':'reconciliation pending.'} {tr("Existing valid explicit work may continue.")}</p>{/if}
    {/if}
    {#if masterStale}<p role="alert">{tr("Domain setting changed. Your draft is retained; reload activity before saving.")}</p>{/if}
    <form onsubmit={event=>{event.preventDefault();void saveMaster();}}><fieldset disabled={!master||reading||locked||masterStale}><legend>{media==='tv'?tr('TV'):tr('Movie')} default import handling</legend><label class="check"><input type="checkbox" bind:checked={masterEnabled} onchange={()=>masterDirty=true}/>{tr("Enable completed-download handling")}</label><p>{tr("Applies to confirmed owned submissions. Disabling stops new imports; already-linked operations retain recovery. Saving also records an explicit native choice.")}</p><button>{tr("Save completed-download handling")}</button>{#if masterDirty}<p>{tr("Unsaved domain changes.")}</p>{/if}</fieldset></form>
  </section>
  <section class="surface" aria-labelledby="refresh-heading"><h2 id="refresh-heading">{tr("Download refresh")}</h2>
    <div class="controls"><label>{tr("Download client")}<select value={provider?.id ?? ''} disabled={reading || locked} onchange={(event) => {const el=event.currentTarget;if(el.value) void chooseProvider(el.value).then(()=>el.value=provider?.id ?? '');else el.value=provider?.id ?? '';}}><option value="">Select a download client</option>{#if provider && !providers?.items.some(item => item.id === provider?.id)}<option value={provider.id}>{provider.name}</option>{/if}{#each providers?.items.filter(isDownloadClient) ?? [] as item (item.id)}<option value={item.id}>{item.name}{item.enabled ? '' : ' (disabled)'}</option>{/each}</select></label><label>{tr("Refresh media")}<select value={media} disabled={reading || locked} onchange={(event) => {const el=event.currentTarget;void changeScope(el.value as MediaDomain).then(()=>el.value=media);}}><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option></select></label></div>
    {#if providers && (providers.total > providers.limit || providers.offset)}<div class="actions"><button disabled={reading || mutating || providers.offset === 0} onclick={() => loadProviders(Math.max(0,providers!.offset-25))}>{tr("Previous clients")}</button><button disabled={reading || mutating || providers.offset + providers.limit >= providers.total} onclick={() => loadProviders(providers!.offset+providers!.limit)}>{tr("Next clients")}</button><span>{tr("Providers")} {formatPageRange(providers.offset,providers.items.length>0?providers.limit:0,providers.total)}{tr("; only download clients shown.")}</span></div>{/if}
    {#if provider}<p>{tr("Provider revision")} {provider.revision}; {provider.enabled ? 'enabled' : 'disabled'}. {provider.settings[media] ? `${media} scope configured.` : `${media} scope is not configured.`}</p>{/if}
    <button class="primary" disabled={reading || locked || !canRefresh} onclick={() => mutate('refresh')}>{tr("Refresh downloads")}</button>
    <h3>{tr("Latest successful snapshot")}</h3>{#if snapshot}
    {@const warning = staleWarning(snapshot)}
    {#if warning}<p role="alert">{tr(warning)}</p>{/if}
    <p>{tr("Observed")} {date(snapshot.observed_at)}{tr(", provider revision")} {snapshot.provider_revision}. {snapshot.total} {tr("downloads.")} {snapshot.command_id ? `Command ${snapshot.command_id}` : tr('Originating command history is unavailable.')}</p><p>{tr("This dated observation may be stale. Unassociated downloads have no known library target.")}</p><!-- svelte-ignore a11y_no_noninteractive_tabindex (The wide client table needs independent keyboard scrolling.) -->
    <div class="scroll" role="region" aria-label={tr("Selected scope observations")} tabindex="0">
      <table>
        <thead><tr><th>{tr("Name")}</th><th>{tr("Scope / category")}</th><th>{tr("Status")}</th><th>{tr("Client progress")}</th><th>{tr("Library association")}</th><th>{tr("Client actions")}</th></tr></thead>
        <tbody>
          {#each snapshot.items as item (item.download.hash)}
            <tr>
              <td>{item.download.name}<small>{item.download.hash}</small></td>
              <td>{item.download.domain} / {item.download.category}</td>
              <td>{statusLabel(item.download)}{#if reason(item.download)}<small>{reason(item.download)}</small>{/if}</td>
              <td><TransferProgress item={item.download} observedAt={snapshot.observed_at} /></td>
              <td>{item.association ? targetLabel(item.association,item.association_name) : tr('Unknown / unassociated')}</td>
              <td>
                {#if provider && canRefresh && snapshot.target.provider_id === provider.id && snapshot.target.media_type === media && snapshot.provider_revision === provider.revision}
                  {@render clientControls(snapshot, item, provider.name, false)}
                {:else}
                  <small>{tr("Client disabled or changed. Check its settings and refresh downloads.")}</small>
                {/if}
              </td>
            </tr>
          {:else}
            <tr><td colspan="6">{tr("Successful observation contains no downloads on this page.")}</td></tr>
          {/each}
        </tbody>
      </table>
    </div>{#if snapshot.total>snapshot.limit||queueOffset}<div class="actions"><button disabled={reading || mutating || queueOffset === 0} onclick={() => {queueOffset = Math.max(0,queueOffset-25); void read();}}>{tr("Previous downloads")}</button><button disabled={reading || mutating || queueOffset+25>=snapshot.total} onclick={() => {queueOffset+=25; void read();}}>Next downloads</button></div>{/if}{:else}<p>{snapshotMessage}</p>{/if}
  </section>
  {#if provider}{#key `${provider.id}:${media}`}<DownloadProcessingPanel {provider} {media} {active} currentPolicy={policies[media]??null} relatedWrite={reading||mutating||writeReadback?'busy':uncertain?'uncertain':relatedWrite} onreload={()=>read(true,false,true)} onwrite={state=>childWrite=state} ondirty={value=>childDirty=value} />{/key}{/if}
  <section class="surface" aria-labelledby="schedule-heading"><h2 id="schedule-heading">{tr("Refresh schedules")}</h2><p>{tr("Enabled schedules become due immediately. Last accepted run records command admission, not download-refresh success.")}</p>
    <ul>{#each schedules as item (`${item.target.provider_id}:${item.target.media_type}`)}<li><button disabled={reading || locked} onclick={() => chooseProvider(item.target.provider_id,item.target.media_type)}>{commandTarget(item)}</button> <small>{item.target.provider_id}</small> {item.intent==='inherited'?tr('Automatic (inherits import policy)'):`Explicitly ${item.requested_enabled?'on':'off'}`}{tr("; effective observation")} {item.enabled ? 'enabled' : 'disabled'}{tr(", revision")} {item.revision}{tr(", provider revision")} {item.provider_revision}{tr("; next due")} {date(item.next_run_at)}{tr("; last accepted run")} {date(item.last_run_at)}{item.error_code ? `; ${refreshProblem(item.error_code)} (${item.error_code})` : ''}</li>{:else}<li>{tr("No saved schedules.")}</li>{/each}</ul>
    {#if provider}<button disabled={reading || locked} onclick={reloadSettings}>{tr("Reload schedule settings")}</button><form onsubmit={(event) => {event.preventDefault(); void mutate('saveSchedule');}} oninput={() => scheduleDirty = true}><fieldset disabled={reading || locked || !scheduleReady || scheduleStale || providerMissing}><legend>{media} {tr("schedule for")} {provider.name}</legend><p>{scheduleRevision === null ? tr('New schedule (no saved revision).') : `Editing schedule revision ${scheduleRevision}.`}{scheduleDirty ? ' Unsaved changes.' : ''}</p>{#if currentSchedule?.intent==='inherited'}<p>{tr("This schedule is automatic and follows the import policy. Saving records an explicit choice that no longer follows it; use the automatic schedule button to return.")}</p>{/if}<label class="check"><input type="checkbox" bind:checked={scheduleEnabled} />{tr("Request automatic observation")}</label><label>{tr("Interval seconds")}<input type="number" bind:value={interval} required min="60" max="86400" step="1" /></label><button disabled={!provider.settings[media] || (scheduleEnabled && !provider.enabled)}>{tr("Save refresh schedule")}</button></fieldset></form>{#if scheduleStale}<p role="alert">{tr("Schedule or provider changed. Your draft is retained; reload settings before saving.")}</p>{/if}{#if policies[media]?.observation_suppressed}<p>{tr("Automatic observation suppressed by schedule deletion.")}</p>{/if}<button disabled={reading||locked||!scheduleReady||scheduleStale||providerMissing||!provider.settings[media]} onclick={()=>mutate('inheritSchedule')}>{tr("Use automatic schedule (60 seconds)")}</button>{#if scheduleRevision !== null}<button disabled={reading || locked || !scheduleReady || scheduleStale || providerMissing} onclick={() => confirmDelete = 'schedule'}>{tr("Delete schedule")}</button>{/if}{/if}
    {#if confirmDelete === 'schedule'}<div class="confirmation"><p>Delete the {media} {tr("refresh schedule for")} {provider?.name}{tr("? This suppresses future automatic observation until you explicitly save or restore an automatic schedule. Existing commands, snapshots and import recovery remain.")}</p><button disabled={reading || locked} onclick={() => mutate('deleteSchedule')}>{tr("Confirm delete schedule")}</button><button onclick={() => confirmDelete = null}>{tr("Keep schedule")}</button></div>{/if}
  </section>
  <section class="surface" aria-labelledby="commands-heading"><h2 id="commands-heading">{tr("Commands")}</h2><div class="controls"><label>{tr("Command media")}<select bind:value={mediaFilter} disabled={reading || locked} onchange={(event) => {mediaFilter = event.currentTarget.value; void filters();}}><option value="">{tr("All media")}</option><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option></select></label><label>{tr("Command status")}<select bind:value={statusFilter} disabled={reading || locked} onchange={(event) => {statusFilter = event.currentTarget.value; void filters();}}><option value="">{tr("All statuses")}</option>{#each commandStatuses as status}<option value={status}>{status}</option>{/each}</select></label></div>
    <SavedViews label="Command" scope={`commands.${mediaFilter||'all'}`} disabled={reading||locked}
      current={()=>({media:mediaFilter,status:statusFilter})} decode={commandView}
      apply={saved=>restoreCommandView(saved.status)} reset={()=>restoreCommandView('')}/>
    {#if commands}<p>{commands.total} {tr("matching commands")}</p><!-- svelte-ignore a11y_no_noninteractive_tabindex (The wide command table needs independent keyboard scrolling.) -->
    <div class="scroll" role="region" aria-label={tr("Refresh command history")} tabindex="0"><table><thead><tr><th>{tr("Command")}</th><th>{tr("Target")}</th><th>{tr("State")}</th><th>{tr("Attempts / error")}</th><th>{tr("Created")}</th></tr></thead><tbody>{#each commands.items as command (command.id)}<tr><td><button disabled={reading || mutating} aria-label={tr('Inspect refresh of {0}, {1}', { 0: commandTarget(command), 1: date(command.created_at) })} onclick={() => inspect(command)}>{tr("Inspect refresh")}</button><small>{command.id}</small></td><td>{commandTarget(command)}<small>{command.target.provider_id}</small></td><td>{command.status}{#if command.suppression_reason === 'download_client_backoff'}<small>{tr("Automatic polling delayed until")} {date(command.suppression_until)}</small>{/if}</td><td>{command.attempts} / {#if command.error_code}{refreshProblem(command.error_code)}<small>{command.error_code}</small>{:else}{tr("No recorded error")}{/if}</td><td>{date(command.created_at)}</td></tr>{:else}<tr><td colspan="5">{tr("No matching commands.")}</td></tr>{/each}</tbody></table></div>{#if commands.total>commands.limit||commandOffset}<div class="actions"><button disabled={reading || mutating || commandOffset===0} onclick={() => {commandOffset=Math.max(0,commandOffset-25); void read();}}>{tr("Previous commands")}</button><button disabled={reading || mutating || commandOffset+25>=commands.total} onclick={() => {commandOffset+=25; void read();}}>{tr("Next commands")}</button></div>{/if}{/if}
    {#if selectedCommand}<section aria-label={tr("Command detail")}><h3>{selectedCommand.name}: {selectedCommand.status}</h3><dl><dt>ID</dt><dd>{selectedCommand.id}</dd><dt>{tr("Target")}</dt><dd>{commandTarget(selectedCommand)}<small>{selectedCommand.target.provider_id}</small></dd><dt>{tr("Provider revision")}</dt><dd>{selectedCommand.provider_revision}</dd><dt>{tr("Priority / attempts")}</dt><dd>{selectedCommand.priority} / {selectedCommand.attempts}</dd><dt>{tr("Created")}</dt><dd>{date(selectedCommand.created_at)}</dd><dt>{tr("Started")}</dt><dd>{date(selectedCommand.started_at)}</dd><dt>{tr("Completed")}</dt><dd>{date(selectedCommand.completed_at)}</dd><dt>{tr("Next attempt")}</dt><dd>{terminal(selectedCommand) ? tr('No further attempt') : date(selectedCommand.next_attempt_at)}</dd><dt>{tr("Error")}</dt><dd>{#if selectedCommand.error_code}{refreshProblem(selectedCommand.error_code)}<small>{selectedCommand.error_code}</small>{:else}{tr("No recorded error")}{/if}</dd><dt>{tr("Admission")}</dt><dd>{selectedCommand.origin === 'legacy_unknown' ? 'Admission source not recorded' : selectedCommand.origin}{selectedCommand.manual_bypass ? ' — manual refresh requested' : ''}</dd><dt>{tr("Polling delay")}</dt><dd>{selectedCommand.suppression_reason === 'download_client_backoff' ? `Automatic polling delayed until ${date(selectedCommand.suppression_until)}. A manual refresh or provider Test can recover the client. New sends remain available.` : tr('No active polling delay for this command.')}</dd><dt>{tr("Items observed")}</dt><dd>{selectedCommand.status === 'succeeded' ? selectedCommand.items_observed : tr('No successful result from this command')}</dd></dl>{#if terminal(selectedCommand)}<button disabled={reading || locked} onclick={() => confirmDelete = 'command'}>{tr("Delete command history")}</button>{:else}<button disabled={reading || locked} onclick={() => mutate('cancel')}>{tr("Cancel command")}</button><p>{tr("Cancellation stops this refresh command, not client downloads.")}</p>{/if}</section>{/if}
    {#if confirmDelete === 'command'}<div class="confirmation"><p>{tr("Delete the history of this refresh")}{selectedCommand?` of ${commandTarget(selectedCommand)}`:''}{tr("? Downloads and media remain intact.")}</p><button disabled={reading || locked} onclick={() => mutate('deleteCommand')}>{tr("Confirm delete history")}</button><button onclick={() => confirmDelete = null}>{tr("Keep history")}</button></div>{/if}
  </section>
</section>
<style>
  .heading{display:flex;justify-content:space-between;align-items:start;gap:1rem}.surface{background:white;border:1px solid #cbd5de;padding:1.25rem;margin:1rem 0}.surface h2{margin-top:0}.controls{display:flex;flex-wrap:wrap;gap:1rem;margin-bottom:1rem}.controls label{min-width:180px;flex:1}.scroll{overflow-x:auto}table{width:100%;border-collapse:collapse;text-align:left}th,td{padding:.7rem;border-bottom:1px solid #dce3e9;vertical-align:top}small{display:block;overflow-wrap:anywhere;color:var(--muted, #596b7b)}fieldset{display:grid;gap:.8rem;border:1px solid #cbd5de;padding:1rem;min-width:0}.check{display:flex;gap:.6rem;align-items:center}.check input{width:auto}li{margin:.7rem 0;overflow-wrap:anywhere}.confirmation{padding:1rem;border-left:3px solid #a12637;background:#fff0f2;margin-top:1rem}.actions{margin-top:1rem}.confirmation button{margin-right:.5rem}@media(max-width:700px){.heading{flex-wrap:wrap}.surface{padding:1rem}.controls{display:block}.controls label{margin-bottom:.7rem}}
</style>
