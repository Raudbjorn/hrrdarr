<script lang="ts">
  import { formatInstant, formatSeconds } from './instant';
  import { getDownloadProcessing, getHistory, getRssCandidate, processDownloads } from './api';
  import type { DownloadProcessing, NativeHistoryEvent, ReleaseTarget, RssCandidate } from './api.generated';
  import { formatBytes } from './backup-view';
  import { HISTORY_DEFAULT_LIMIT } from './history-view';
  import { canResumeProcessing, processingDiagnostic } from './pathDiagnostics';
  import { clientAttemptLabel } from './provider-draft';
  import { scanReasonText } from './downloaded-scan-state';
  import { hashFor, libraryHash } from './routes';
  import { providerLabel, targetLabel } from './target-label';

  let { id }: { id: string } = $props();
  let receipt = $state<RssCandidate | null>(null), processing = $state<DownloadProcessing | null>(null);
  let imported = $state<NativeHistoryEvent | null>(null);
  let loading = $state(true), error = $state(''), refresh = $state(0);
  let retrying = $state(false), retryError = $state('');
  const retryable = $derived(processing && !processing.scan_reserved && ['blocked', 'cancelled'].includes(processing.status) ? processing : null);
  async function retry(row: DownloadProcessing) {
    if (retrying) return;
    retrying = true; retryError = '';
    const result = await processDownloads({ provider_id: row.provider_id, provider_revision: row.provider_revision,
      media_type: row.target.media_type, receipt_ids: [row.receipt_id] });
    retrying = false;
    if (!result.ok) retryError = `The import was not confirmed as queued: ${result.error}`;
    refresh++;
  }
  const target = $derived(receipt?.target);
  const diagnostic = $derived(processing && processingDiagnostic(processing));
  const reasons = $derived([...new Set([processing?.error_code, receipt?.error_code, ...(processing?.reasons ?? []), ...(receipt?.reasons ?? [])].filter(Boolean))]);
  const date = (seconds: number) => formatSeconds(seconds);

  function matches(candidate: RssCandidate, row: DownloadProcessing) {
    const a = candidate.target, b = row.target;
    if (row.receipt_id !== candidate.id || row.provider_id !== candidate.source.client_id ||
        row.provider_revision !== candidate.source.client_revision) return false;
    if (a?.media_type === 'movies') return b.media_type === 'movies' && a.movie_id === b.movie_id;
    return a?.media_type === 'tv' && b.media_type === 'tv' && a.series_id === b.series_id &&
      a.episode_ids.length === b.episode_ids.length && a.episode_ids.every((episode, i) => episode === b.episode_ids[i]);
  }

  async function historyFor(owner: ReleaseTarget, operation: string) {
    const movie = owner.media_type === 'movies';
    const targetId = movie ? owner.movie_id : owner.episode_ids[0];
    const history = await getHistory({ media_type: owner.media_type, limit: HISTORY_DEFAULT_LIMIT,
      ...(movie ? { movie_id: targetId } : { episode_id: targetId }) });
    if (!history.ok) return history;
    const event = history.data.items.find(item => item.origin === 'native_import' && item.id === operation &&
      item.file.media_type === owner.media_type && item.target.media_type === (movie ? 'movie' : 'episode') && item.target.id === targetId);
    return { ok: true, data: event?.origin === 'native_import' ? event : null } as const;
  }

  $effect(() => {
    const key = id.toLowerCase();
    refresh;
    let stopped = false, reading = false, timer: ReturnType<typeof setTimeout> | undefined;
    receipt = null; processing = null; imported = null; error = '';

    function finish(poll: boolean, message = '') {
      reading = false; loading = false; stopped = !poll; error = message;
      if (poll && !document.hidden) timer = setTimeout(read, 5000);
    }
    async function read() {
      if (stopped || reading || document.hidden) return;
      reading = true; loading = true;
      const result = await getRssCandidate(key);
      if (stopped) return;
      if (!result.ok) return finish(false, result.code === 'rss_candidate_not_found' ? 'This receipt could not be found.' : `Could not read this receipt: ${result.error}`);
      const candidate = result.data;
      if (candidate.id !== key || (candidate.target && candidate.target.media_type !== candidate.source.media_type)) {
        return finish(false, 'The server returned a different receipt or media type.');
      }
      receipt = candidate;
      if (candidate.status !== 'observed') return finish(['pending', 'prepared', 'submitting', 'reconciling'].includes(candidate.status));
      if (document.hidden) return finish(true);
      const record = await getDownloadProcessing(key);
      if (stopped) return;
      if (!record.ok) {
        if (record.status === 404 && record.code === 'processing_not_found') return finish(true);
        return finish(false, `Could not read import progress: ${record.error}`);
      }
      const row = record.data;
      if (!matches(candidate, row)) return finish(false, 'Import details do not match this receipt, client revision or library target.');
      processing = row;
      if (row.status === 'imported' && row.operation_id) {
        if (document.hidden) return finish(true);
        const history = await historyFor(row.target, row.operation_id);
        if (stopped) return;
        if (!history.ok) return finish(false, `Could not read import history: ${history.error}`);
        imported = history.data;
      }
      finish(['queued', 'checking', 'importing'].includes(row.status) && !canResumeProcessing(row));
    }
    function visibility() { clearTimeout(timer); if (!document.hidden) void read(); }
    document.addEventListener('visibilitychange', visibility);
    void read();
    return () => { stopped = true; clearTimeout(timer); document.removeEventListener('visibilitychange', visibility); };
  });
</script>

<section class="receipt" aria-label="Download receipt">
  <div class="actions">
    <a href={hashFor('activity')}>Back to Queue</a>
    <button type="button" disabled={loading} onclick={() => refresh++}>{error ? 'Retry reading receipt' : 'Refresh receipt'}</button>
  </div>
  {#if loading && !receipt}<p role="status">Loading receipt…</p>{/if}
  {#if error}<p role="alert" class="error">{error}{receipt ? ' Showing the last available details.' : ''}</p>{/if}
  {#if retryError}<p role="alert" class="error">{retryError}</p>{/if}
  {#if receipt}
    <h2>{receipt.title || 'Untitled release'}</h2>
    <div role="status">
      {#if processing}
        {#if canResumeProcessing(processing)}<strong>{processing.error_code === 'import_failed' ? 'Import failed.' : 'Import needs attention.'}</strong> Review the existing operation in Queue before resuming it.
        {:else if processing.status === 'blocked'}<strong>Import blocked.</strong> Correct the reason below, then retry the import.
        {:else if processing.status === 'cancelled'}<strong>Import cancelled.</strong> This did not cancel the download.
        {:else if processing.status === 'imported'}<strong>Imported.</strong> The import is recorded in the library.
        {:else if processing.status === 'checking'}Checking the completed download for import.
        {:else if processing.status === 'queued'}Import queued. Next check after {date(processing.next_attempt_at)}.
        {:else if processing.resume_requested}Waiting to resume the recorded import.
        {:else}Importing the completed download.{/if}
      {:else if receipt.status === 'pending' && receipt.error_code === 'download_client_unavailable'}Pending. Waiting for an eligible download client.
      {:else if receipt.status === 'pending'}Pending selection checks. No submission confirmed.
      {:else if receipt.status === 'prepared'}Ready to submit to the download client.
      {:else if receipt.status === 'submitting'}Submitting to the download client. The result is not confirmed.
      {:else if receipt.status === 'reconciling'}Submission uncertain. Checking the client before any further action.
      {:else if receipt.status === 'needs_attention'}Submission uncertain. Check the client before requesting another download.
      {:else if receipt.status === 'observed'}Observed in the download client. No import confirmed.
      {:else if receipt.status === 'rejected'}Release rejected. No download confirmed.
      {:else if receipt.status === 'cancelled'}Selection cancelled.
      {:else}Receipt status: {receipt.status}.{/if}
    </div>
    {#if diagnostic}<p role="alert">{diagnostic}</p>{/if}
    {#if processing?.scan_reserved}<p>A downloaded-folder scan owns this receipt. Continue through the scan, not a new download.</p>{/if}
    {#if reasons.length}
      <p>Reason: {reasons.join(', ').replaceAll('_', ' ')}</p>
      <details><summary>Diagnostic codes</summary><code>{reasons.join(', ')}</code></details>
    {/if}
    {#if processing?.reasons.includes('original_name_kept_no_format')}<p>Renaming is on, but no format is set, so the file kept its original name. Set one in <a href={hashFor('naming')}>Naming settings</a>, then rename the title’s files.</p>{/if}
    {#if processing?.error_code === 'path_mapping_missing'}<p>The client path needs a mapping. Open <a href={hashFor('providers')}>Remote path mappings in Providers</a>. Saving the mapping retries this import.</p>{/if}
    {#each (processing?.reasons ?? []).filter(reason => reason === 'minimum_free_space' || reason === 'working_folder') as reason}<p>{scanReasonText(reason)}. See Import policy in <a href={hashFor('media-management')}>Media management</a>.</p>{/each}
    {#if retryable}{@const row = retryable}<button type="button" disabled={retrying || loading} onclick={() => retry(row)}>Retry import</button>{/if}
    {#if receipt.not_before}<p>Next decision after {date(receipt.not_before)}.</p>{/if}
    {#if target}
      <p>{targetLabel(target, receipt.target_name)}</p>
      {#if imported}
        <p>Import history: {imported.file.media_type === 'tv' ? 'Episode' : 'Movie'} file {imported.file.id} · {imported.destination.split('/').pop()} · {formatBytes(imported.size_bytes)} · {formatInstant(imported.imported_at)}</p>
      {:else if processing?.status === 'imported' && processing.operation_id && !loading && !error}
        <p>No matching event in the latest {HISTORY_DEFAULT_LIMIT} entries for this target. Check History for the operation below.</p>
      {/if}
      <div class="actions">
        <a href={libraryHash(target.media_type, target.media_type === 'tv' ? target.series_id : target.movie_id)}>{target.media_type === 'tv' ? 'View series files' : 'View movie files'}</a>
        <a href={hashFor('history')}>View History</a>
      </div>
    {/if}
    <dl>
      <dt>Submission</dt><dd>{receipt.status}</dd>
      {#if processing}
        <dt>Processing</dt><dd>{processing.status}</dd>
        {#if processing.operation_id}<dt>Import</dt><dd>{processing.operation_id}: {processing.import_phase ?? 'Awaiting status'}</dd>{/if}
        {#if processing.scan_command_id}<dt>Scan</dt><dd>{processing.scan_command_id}</dd>{/if}
      {/if}
      <dt>Updated</dt><dd>{date(processing?.updated_at ?? receipt.updated_at)}</dd>
      <dt>Receipt</dt><dd>{receipt.id}</dd>
      {#if receipt.origin.kind === 'search'}<dt>Search</dt><dd>{receipt.origin.mode} · {receipt.origin.command_id}</dd>{:else}<dt>Source</dt><dd>RSS</dd>{/if}
      <dt>Indexer</dt><dd>{providerLabel(receipt.indexer_name, 'indexer')}<small>{receipt.source.indexer_id} · revision {receipt.source.indexer_revision}</small></dd>
      {#if receipt.source.client_id}<dt>Client</dt><dd>{providerLabel(receipt.client_name, 'client')}<small>{receipt.source.client_id} · revision {receipt.source.client_revision}</small></dd>{/if}
    </dl>
    {#if receipt.client_attempts.length}
      <details><summary>Download client attempts</summary>
        <ol>{#each receipt.client_attempts as attempt (attempt.ordinal)}<li>{clientAttemptLabel(attempt.state)} · {providerLabel(attempt.client_name, 'client')}{attempt.error_code ? ` · ${attempt.error_code}` : ''}<small>{attempt.client_id} · revision {attempt.client_revision}</small></li>{/each}</ol>
      </details>
    {/if}
  {/if}
</section>

<style>
  .receipt{background:white;border:1px solid #cbd5de;padding:1.25rem;max-width:76ch;overflow-wrap:anywhere}
  .actions{align-items:center;gap:1rem}a{color:var(--link, #194a8e);text-underline-offset:.15em}
  dl{border-top:1px solid #dce3e9;padding-top:1rem;grid-template-columns:8rem minmax(0,1fr)}
  summary{cursor:pointer;font-weight:600}small{display:block;color:var(--muted, #485f72)}
  @media(max-width:520px){.receipt{padding:1rem}dl{display:block}dd{margin-bottom:.7rem}}
</style>
