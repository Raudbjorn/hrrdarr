<script lang="ts">
  import { refreshOn } from './realtime';
  import { useTranslation } from './i18n';
  import { formatSeconds } from './instant';
  import { onMount } from 'svelte';
  import type { ApiPage, MetadataCommand, MetadataRefreshSchedule, SceneRefreshSchedule, MetadataRefreshTarget } from './api.generated';
  import { getSceneRefresh, updateSceneRefresh, listMetadataSchedules, cancelMetadataPass, listMetadataCommands, getMetadataCommand, createMetadataCommand, cancelMetadataCommand, deleteMetadataCommand } from './api';

  const tr = useTranslation();
  let {target, onreload, collectionPending=false}: {target:MetadataRefreshTarget; collectionPending?:boolean; onreload:()=>void} = $props();
  let page: ApiPage<MetadataCommand> | null = $state(null), selected: MetadataCommand | null = $state(null);
  let schedule = $state<MetadataRefreshSchedule | null>(null);
  let scene = $state<SceneRefreshSchedule | null>(null);
  let sceneNotice = $state('');
  const failures: Record<string, string> = {
    ambiguous: 'Ambiguous scene numbers. More than one episode matched.',
    unresolved: 'Unresolved scene numbers. The source and library do not fully match.',
    invalid_response: 'The scene mapping response was invalid.',
    unavailable: 'The scene mapping service was unavailable.',
    rate_limited: 'The scene mapping service requested a delay.',
    interrupted: 'The previous scene refresh was interrupted.',
    storage_error: 'Could not save the scene mapping.'
  };
  let scheduleError = $state(''), confirmPass = $state<string | null>(null);
  let offset = $state(0), busy = $state(false), ready = $state(false), uncertain = $state(false), confirming = $state(false), error = $state(''), notice = $state('');
  let alive = true, timer: ReturnType<typeof setTimeout> | undefined;
  const terminal = (command:MetadataCommand) => ['succeeded','failed','cancelled'].includes(command.status);
  const date = (value:number|null) => value === null ? 'Not recorded' : formatSeconds(value);
  const matches = (command:MetadataCommand) => command.target.media_type === target.media_type && (command.target.media_type === 'tv' && target.media_type === 'tv' ? command.target.series_id === target.series_id : command.target.media_type === 'movies' && target.media_type === 'movies' && command.target.movie_id === target.movie_id);
  function pollLater() {
    clearTimeout(timer);
    if (alive && !document.hidden) timer = setTimeout(() => void read(),5000);
  }
  async function read(explicit = false) {
    if (!alive || busy || document.hidden) return;
    busy = true; clearTimeout(timer);
    const query = target.media_type === 'tv' ? {media_type:target.media_type,series_id:target.series_id,limit:25,offset} : {media_type:target.media_type,movie_id:target.movie_id,limit:25,offset};
    const [result, schedules, numbers] = await Promise.all([
      listMetadataCommands(query), listMetadataSchedules(),
      target.media_type === 'tv' ? getSceneRefresh(target.series_id) : null
    ]);
    if (!alive) return;
    scene = target.media_type === 'tv' && numbers?.ok && numbers.data?.series_id === target.series_id ? numbers.data : null;
    schedule = schedules.ok ? schedules.data.find(item => item.media_type === target.media_type) ?? null : null;
    scheduleError = schedule ? '' : 'Could not read the library refresh schedule.';
    if (confirmPass !== schedule?.run_id) confirmPass = null;
    let success = result.ok;
    if (result.ok && result.data.items.every(matches)) {
      page = result.data;
      if (!selected && result.data.items.length) selected = result.data.items[0];
    } else {
      success = false; ready = false; error = result.ok ? 'Metadata history did not match this library target.' : result.error;
    }
    if (success && selected && !document.hidden) {
      const detail = await getMetadataCommand(selected.id);
      if (!alive) return;
      if (detail.ok && matches(detail.data)) selected = detail.data;
      else if (!detail.ok && detail.status === 404) {selected = null; confirming = false;}
      else {success = false; ready = false; error = detail.ok ? 'Metadata command target mismatch.' : detail.error;}
    }
    if (success) {
      ready = true;
      if (explicit) {uncertain = false; error = ''; notice = 'Metadata command status checked. Inspect the recorded outcome before requesting another refresh.';}
    }
    busy = false; pollLater();
  }
  async function mutate(action:'refresh'|'cancel'|'delete') {
    if (!ready || busy || uncertain || (action !== 'refresh' && !selected)) return;
    busy = true; clearTimeout(timer); error = ''; notice = ''; confirming = false;
    const result = action === 'refresh' ? await createMetadataCommand({target,priority:'normal'}) : action === 'cancel' ? await cancelMetadataCommand(selected!.id) : await deleteMetadataCommand(selected!.id);
    if (!alive) return;
    if (result.ok) {
      if (action === 'delete') selected = null;
      else if (result.data && matches(result.data)) selected = result.data;
      else {error = 'Metadata command target mismatch.'; ready = false;}
      notice = action === 'refresh' ? 'Metadata refresh requested.' : action === 'cancel' ? 'Cancellation requested for this metadata command.' : 'Metadata command history deleted. Library records and files remain.';
    } else {
      error = `${result.error}${result.code ? ` (${result.code})` : ''}`;
      uncertain = !result.status;
      if (uncertain) {offset = 0; error += ' The request may have committed. Check metadata status before another action; no request will be retried automatically.';}
    }
    busy = false; await read();
  }
  async function toggleSceneRefresh() {
    if (busy || !scene?.scene_numbering || scene.tvdb_id === null || target.media_type !== 'tv') return;
    busy = true;
    clearTimeout(timer);
    const enabled = !scene.enabled;
    const result = await updateSceneRefresh(target.series_id, {
      tvdb_id: scene.tvdb_id, revision: scene.revision, enabled
    });
    if (!alive) return;
    sceneNotice = '';
    if (result.ok && result.data.series_id === target.series_id) scene = result.data;
    else {
      scene = null;
      sceneNotice = !result.ok && result.status === 409
        ? 'The series settings changed. Review the latest schedule before trying again.'
        : 'The change could not be confirmed. Check the current schedule before trying again.';
    }
    busy = false;
    await read();
  }
  async function cancelLibraryRefresh() {
    if (busy || !confirmPass || confirmPass !== schedule?.run_id) return;
    busy = true; clearTimeout(timer); notice = ''; error = '';
    const result = await cancelMetadataPass(confirmPass);
    if (!alive) return;
    if (result.ok && result.data === confirmPass) notice = 'Library refresh cancelled. Shared requests will continue.';
    else error = !result.ok && result.status ? result.error : 'Cancellation outcome unknown. Check the library refresh status.';
    confirmPass = null;
    busy = false; await read();
  }
  onMount(() => {
    alive = true; void read();
    const visibility = () => {clearTimeout(timer); if (!document.hidden) void read();};
    const unsubscribe = refreshOn(['command'], visibility);
    document.addEventListener('visibilitychange',visibility);
    return () => {unsubscribe(); alive = false; clearTimeout(timer); document.removeEventListener('visibilitychange',visibility);};
  });
</script>
<section class="metadata-refresh" aria-label={tr("Metadata refresh")}>
  <h2>{tr("Metadata refresh")}</h2>
  {#if collectionPending && selected?.status !== 'succeeded'}
    <p role="status">{tr("This movie was added from a collection. Full movie details have not loaded yet. Release dates, runtime and credits may be missing. Use Refresh metadata to request them.")}</p>
  {:else if target.media_type === 'movies' && page?.total === 0}
    <p>{tr("No metadata refresh is recorded for this movie. Use Refresh metadata to check for updated details.")}</p>
  {/if}
  {#if scheduleError}<p role="alert">{scheduleError}</p>{/if}
  {#if schedule}
    <details>
      <summary>{target.media_type === 'tv' ? tr('TV') : tr('Movie')} {tr("library refresh every")} {schedule.interval_seconds / 3600} hours</summary>
      <p>{schedule.run_id ? 'In progress since ' + date(schedule.started_at) : 'Next refresh ' + date(schedule.next_run_at)}</p>
      {#if schedule.last_result}<p>{tr("Last run")} {schedule.last_result} at {date(schedule.completed_at)}</p>{/if}
      {#if schedule.started_at !== null}<p>{schedule.refreshed} {tr("refreshed,")} {schedule.failed} {tr("failed,")} {schedule.skipped} {tr("skipped.")}</p>{/if}
      {#if schedule.run_id}
        {#if confirmPass}
          <p>{tr("Stop this refresh for the whole")} {target.media_type === 'tv' ? tr('TV') : 'movie'} {tr("library? Shared requests will continue.")}</p>
          <button disabled={busy} onclick={cancelLibraryRefresh}>{tr("Confirm cancellation")}</button>
          <button disabled={busy} onclick={() => confirmPass = null}>{tr("Keep refreshing")}</button>
        {:else}
          <button disabled={busy} onclick={() => confirmPass = schedule?.run_id ?? null}>{tr("Cancel library refresh")}</button>
        {/if}
      {/if}
    </details>
  {/if}
  {#if target.media_type === 'tv'}
    <details>
      <summary>{tr("Scene mapping refresh")}{scene ? (scene.enabled ? ' enabled' : ' disabled') : ''}</summary>
      {#if sceneNotice}<p role="alert">{sceneNotice}</p>{/if}
      {#if !scene}
        <p role="status">{busy ? tr('Checking scene schedule…') : tr('Could not read the scene schedule.')}</p>
      {:else if !scene.tvdb_id}
        <p>{tr("A valid TVDB ID is required to refresh scene numbers.")}</p>
      {:else if !scene.scene_numbering}
        <p>{tr("Enable scene numbering under Library settings to use this schedule.")}</p>
      {:else}
        <p>{tr("Send TVDB ID")} {scene.tvdb_id} {tr("to TheXEM every")} {scene.interval_seconds / 3600} {tr("hours. A complete match replaces this series’ saved scene numbers.")}</p>
        {#if scene.enabled}
          <p role="status">{scene.running ? tr('Refreshing scene numbers…') : 'Next scene refresh ' + date(scene.next_run_at)}</p>
          {#if scene.outcome}
            <p>{tr("Last check")} {date(scene.completed_at)}</p>
            {#if scene.outcome === 'succeeded'}
              <p role="status">Verified scene numbers for {scene.mapped} {tr("episodes.")}</p>
            {:else}
              <p role="status">{failures[scene.outcome] ?? tr('Scene refresh failed.')} {tr("Saved numbers are unchanged.")}</p>
            {/if}
          {/if}
        {/if}
        <button disabled={busy} onclick={toggleSceneRefresh}>{scene.enabled ? tr('Disable scene refresh') : tr('Enable scene refresh')}</button>
      {/if}
    </details>
  {/if}
  <p>{tr("Refresh this")} {target.media_type === 'tv' ? 'series' : 'movie'} {tr("from its catalogue identity. This does not scan media, download artwork or search for releases.")}</p>
  <div class="actions"><button disabled={!ready || busy || uncertain} onclick={() => mutate('refresh')}>{tr("Refresh metadata")}</button><button disabled={busy} onclick={() => read(true)}>{tr("Check metadata status")}</button></div>
  {#if busy}<p role="status">{tr("Checking metadata refresh…")}</p>{/if}{#if error}<p role="alert" class="error">{tr(error)}</p>{/if}{#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if page}<p>{page.total} {tr("metadata commands for this title.")}</p><ul>{#each page.items as command (command.id)}<li><button disabled={busy} aria-current={selected?.id === command.id ? 'true' : undefined} onclick={() => {selected = command; confirming = false; void read();}}>{command.name}: {command.status} ({command.id})</button></li>{/each}</ul><div class="actions"><button disabled={busy || offset===0} onclick={() => {offset=Math.max(0,offset-25); void read();}}>{tr("Previous metadata commands")}</button><button disabled={busy || offset+25>=page.total} onclick={() => {offset+=25; void read();}}>{tr("Next metadata commands")}</button></div>{/if}
  {#if selected}
    <div aria-label={tr("Metadata command detail")}><h3>{selected.name}: {selected.status}</h3><dl><dt>{tr("Command ID")}</dt><dd>{selected.id}</dd><dt>{tr("Library target")}</dt><dd>{selected.target.media_type} {selected.target.media_type === 'tv' ? selected.target.series_id : selected.target.movie_id}</dd><dt>{tr("Catalogue ID")}</dt><dd>{selected.external_id}</dd><dt>{tr("Attempts / priority")}</dt><dd>{selected.attempts} / {selected.priority}</dd><dt>{tr("Created")}</dt><dd>{date(selected.created_at)}</dd><dt>{tr("Started")}</dt><dd>{date(selected.started_at)}</dd><dt>{tr("Completed")}</dt><dd>{date(selected.completed_at)}</dd><dt>{tr("Next attempt")}</dt><dd>{terminal(selected) ? tr('No further attempt') : date(selected.next_attempt_at)}</dd><dt>{tr("Error")}</dt><dd>{selected.error_code === 'metadata_response_too_large' ? tr('This series catalog exceeds the supported size of 16 MiB.') : selected.error_code ?? tr('No recorded error')}</dd><dt>{tr("Records updated")}</dt><dd>{selected.status === 'succeeded' ? selected.records_updated : tr('No successful result from this command')}</dd></dl>
      {#if selected.status === 'succeeded'}<p>{tr("Metadata refresh completed. Reload library details to view the current catalogue facts. Reloading discards unsaved library settings.")}</p><button disabled={busy} onclick={onreload}>{tr("Reload library details")}</button>{/if}
      {#if terminal(selected)}<button disabled={busy || uncertain || !ready} onclick={() => confirming=true}>{tr("Delete metadata command history")}</button>{:else}<button disabled={busy || uncertain || !ready} onclick={() => mutate('cancel')}>{tr("Cancel metadata refresh")}</button>{/if}
    </div>
  {/if}
  {#if confirming}<p>{tr("Delete only this terminal command history? Library records and files remain intact.")}</p><div class="actions"><button disabled={busy || uncertain} onclick={() => mutate('delete')}>{tr("Confirm delete metadata history")}</button><button onclick={() => confirming=false}>{tr("Keep metadata history")}</button></div>{/if}
</section>
<style>
  .metadata-refresh{border-top:1px solid #cbd5de;border-bottom:1px solid #cbd5de;padding:1rem 0;margin:1.5rem 0}.metadata-refresh h2{margin-top:0}ul{list-style:none;padding:0;max-height:15rem;overflow:auto}li{margin:.35rem 0}li button{width:100%;text-align:left;overflow-wrap:anywhere}dd{overflow-wrap:anywhere}.actions{margin:.75rem 0}
</style>
