<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { getDownloadProcessing, getDownloadedScanCommand, getHistory, getRssCandidate, listDownloadedScanChildren, listDownloadedScanMembers, processDownloads, resolveUncertain } from './api';
  import type { Result } from './api';
  import type { ApiPage, DownloadedScanCommand, DownloadProcessing, NativeHistoryEvent, ReleaseTarget, RssCandidate, ScanChild, ScanChildMember, UncertainAction } from './api.generated';
  import { formatInstant, formatSeconds } from './instant';
  import { formatBytes } from './backup-view';
  import { HISTORY_DEFAULT_LIMIT } from './history-view';
  import { canResumeProcessing, processingDiagnostic } from './pathDiagnostics';
  import { reason as jobReason, statusLabel } from './download-status';
  import { clientAttemptLabel } from './provider-draft';
  import { describeCoverage, episodeOutcomes, scanFileReason, scanFileState, scanReasonText } from './downloaded-scan-state';
  import { importReasons, refusedByProfile } from './release-reasons';
  import { hashFor, libraryHash, receiptHash, scanHash } from './routes';
  import { providerLabel, targetLabel } from './target-label';
  import { episodeCode } from './wanted-view';

  const tr = useTranslation();

  let { id }: { id: string } = $props();
  let receipt = $state<RssCandidate | null>(null), processing = $state<DownloadProcessing | null>(null);
  let imported = $state<NativeHistoryEvent | null>(null);
  // A pack is imported by a scan, one file at a time.
  let scan = $state<DownloadedScanCommand | null>(null), scanFiles = $state<ScanChild[]>([]);
  // The episodes of a selected file never change, so they are read once.
  let allFiles = $state(true);
  let members = $state.raw(new Map<string, ScanChildMember[]>());
  // Selected files whose episodes were too many to read in full.
  let cutShort = $state.raw(new Set<string>());
  let loading = $state(true), error = $state(''), refresh = $state(0);
  let retrying = $state(false), retryError = $state('');
  const retryable = $derived(processing && !processing.scan_reserved && !processing.imported_elsewhere && ['blocked', 'cancelled'].includes(processing.status) ? processing : null);
  async function retry(row: DownloadProcessing, anyway = false) {
    if (retrying) return;
    if (anyway && !await confirmAction('Import this download although the profile refuses it? It replaces an existing file, even a better one.')) return;
    retrying = true; retryError = '';
    const result = await processDownloads({ provider_id: row.provider_id, provider_revision: row.provider_revision,
      media_type: row.target.media_type, receipt_ids: [row.receipt_id], import_anyway: anyway });
    retrying = false;
    if (!result.ok) retryError = `The import was not confirmed as queued: ${result.error}`;
    refresh++;
  }
  async function settle(action: UncertainAction) {
    if (!receipt || retrying) return;
    retrying = true; retryError = '';
    const result = await resolveUncertain(receipt.id, action);
    retrying = false;
    if (!result.ok) retryError = result.error;
    refresh++;
  }
  const target = $derived(receipt?.target);
  const diagnostic = $derived(processing && processingDiagnostic(processing));
  const reasons = $derived([...new Set([processing?.error_code, receipt?.error_code, ...(processing?.reasons ?? []), ...(receipt?.reasons ?? [])].filter((reason): reason is string => Boolean(reason)))]);
  const SCAN_FILES = 100, SCAN_PAGES = 20;
  // Every page of a list, up to a limit; `complete` is false when some rows were left out.
  async function allPages<T>(read: (page: { limit: number; offset: number }) => Promise<Result<ApiPage<T>>>) {
    const items: T[] = [];
    for (let page = 0; page < SCAN_PAGES; page++) {
      const result = await read({ limit: SCAN_FILES, offset: items.length });
      if (!result.ok) return result;
      items.push(...result.data.items);
      if (items.length >= result.data.total || !result.data.items.length) return { ok: true, data: { items, complete: items.length >= result.data.total } } as const;
    }
    return { ok: true, data: { items, complete: false } } as const;
  }
  const episodes = $derived(scan && receipt?.target_name ? episodeOutcomes(receipt.target_name.episodes, scanFiles, members, scan, allFiles) : []);
  const date = (seconds: number) => formatSeconds(seconds);

  function matches(candidate: RssCandidate, row: DownloadProcessing) {
    const a = candidate.target, b = row.target;
    if (row.receipt_id !== candidate.id || row.provider_id !== candidate.source.client_id) return false;
    if (a?.media_type === 'movies') return b.media_type === 'movies' && a.movie_id === b.movie_id;
    return a?.media_type === 'tv' && b.media_type === 'tv' && a.series_id === b.series_id &&
      a.episode_ids.length === b.episode_ids.length && a.episode_ids.every((episode, i) => episode === b.episode_ids[i]);
  }

  async function historyFor(owner: ReleaseTarget, operation: string) {
    const movie = owner.media_type === 'movies';
    const targetId = movie ? owner.movie_id : owner.episode_ids[0];
    const history = await getHistory({ media_type: owner.media_type, origin: 'native_import', limit: HISTORY_DEFAULT_LIMIT,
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
    receipt = null; processing = null; imported = null; scan = null; scanFiles = []; members = new Map(); cutShort = new Set(); error = '';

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
      if (row.scan_command_id) {
        const media = row.target.media_type, scanId = row.scan_command_id;
        const [parent, files] = await Promise.all([getDownloadedScanCommand(media, row.scan_command_id),
          allPages(page => listDownloadedScanChildren(media, scanId, page))]);
        if (stopped) return;
        if (!parent.ok || !files.ok) return finish(false, `Could not read the files of this download: ${parent.ok ? files.ok ? '' : files.error : parent.error}`);
        const listed = files.data.items.filter(file => file.kind === 'file');
        const known = new Map(members), partial = new Set(cutShort), unread = media === 'tv' ? listed.filter(file => file.selected && !known.has(file.id)) : [];
        for (const file of unread) {
          const covered = await allPages(page => listDownloadedScanMembers(media, scanId, file.id, page));
          if (stopped) return;
          if (!covered.ok) return finish(false, `Could not read the episodes of this download: ${covered.error}`);
          known.set(file.id, covered.data.items);
          if (!covered.data.complete) partial.add(file.id);
        }
        members = known;
        cutShort = partial;
        scan = parent.data;
        scanFiles = listed;
        allFiles = files.data.complete && !listed.some(file => partial.has(file.id));
      }
      if (row.status === 'imported' && row.operation_id) {
        if (document.hidden) return finish(true);
        const history = await historyFor(row.target, row.operation_id);
        if (stopped) return;
        if (!history.ok) return finish(false, `Could not read import history: ${history.error}`);
        imported = history.data;
      }
      finish(['queued', 'checking', 'importing'].includes(row.status) && !canResumeProcessing(row) || scan?.completed_at === null);
    }
    function visibility() { clearTimeout(timer); if (!document.hidden) void read(); }
    document.addEventListener('visibilitychange', visibility);
    void read();
    return () => { stopped = true; clearTimeout(timer); document.removeEventListener('visibilitychange', visibility); };
  });
</script>

<section class="receipt" aria-label={tr("Download receipt")}>
  <div class="actions">
    <a href={hashFor('activity')}>{tr("Back to Queue")}</a>
    <button type="button" disabled={loading} onclick={() => refresh++}>{error ? tr('Retry reading receipt') : tr('Refresh receipt')}</button>
  </div>
  {#if loading && !receipt}<p role="status">{tr("Loading receipt…")}</p>{/if}
  {#if error}<p role="alert" class="error">{tr(error)}{receipt ? ' Showing the last available details.' : ''}</p>{/if}
  {#if retryError}<p role="alert" class="error">{retryError}</p>{/if}
  {#if receipt}
    <h2>{receipt.title || 'Untitled release'}</h2>
    <div role="status">
      {#if processing}
        {#if processing.imported_elsewhere}<strong>{tr("Imported.")}</strong> {tr("Its file reached the library through Manual import or a folder scan.")}
        {:else if canResumeProcessing(processing)}<strong>{processing.error_code === 'import_failed' ? 'Import failed.' : tr('Import needs attention.')}</strong> {tr("Review the existing operation in Queue before resuming it.")}
        {:else if processing.status === 'blocked' && scan && scan.coverage.covered > 0 && scan.coverage.missing > 0}<strong>{tr("Partly imported.")}</strong> {tr("Some episodes are still missing. See the episodes below.")}
        {:else if processing.status === 'blocked'}<strong>{tr("Import blocked.")}</strong> {tr("Correct the reason below, then retry the import.")}
        {:else if processing.status === 'cancelled'}<strong>{tr("Import cancelled.")}</strong> {tr("This did not cancel the download.")}
        {:else if processing.status === 'imported'}<strong>{tr("Imported.")}</strong> {tr("The import is recorded in the library.")}
        {:else if processing.status === 'checking'}{tr("Checking the completed download for import.")}
        {:else if processing.status === 'queued'}Import queued. Next check after {date(processing.next_attempt_at)}.
        {:else if processing.resume_requested}{tr("Waiting to resume the recorded import.")}
        {:else}{tr("Importing the completed download.")}{/if}
      {:else if receipt.status === 'pending' && receipt.error_code === 'download_client_unavailable'}{tr("Pending. Waiting for an eligible download client.")}
      {:else if receipt.status === 'pending'}Pending selection checks. No submission confirmed.
      {:else if receipt.status === 'prepared'}{tr("Ready to submit to the download client.")}
      {:else if receipt.status === 'submitting'}{tr("Submitting to the download client. The result is not confirmed.")}
      {:else if receipt.status === 'reconciling'}{tr("Submission uncertain. Checking the client before any further action.")}
      {:else if receipt.status === 'needs_attention'}hrrdarr does not know whether the client accepted this download.
      {:else if receipt.status === 'observed'}{tr("Observed in the download client. No import confirmed.")}
      {:else if receipt.status === 'rejected'}{tr("Release rejected. No download confirmed.")}
      {:else if receipt.status === 'cancelled'}{tr("Selection cancelled.")}
      {:else}{tr("Receipt status:")} {receipt.status}.{/if}
    </div>
    {#if diagnostic}<p role="alert">{diagnostic}</p>{/if}
    {#if processing?.scan_reserved}<p>{tr("A downloaded-folder scan owns this receipt. Continue through the scan, not a new download.")}</p>{/if}
    {#if reasons.length}
      <p>{tr("Reason:")} {importReasons(reasons).join('. ')}.</p>
      <details><summary>{tr("Diagnostic codes")}</summary><code>{reasons.join(', ')}</code></details>
    {/if}
    {#if processing?.reasons.includes('original_name_kept_no_format')}<p>{tr("Renaming is on, but no format is set, so the file kept its original name. Set one in")} <a href={hashFor('naming')}>{tr("Naming settings")}</a>{tr(", then rename the title’s files.")}</p>{/if}
    {#each (processing?.reasons ?? []).filter(reason => reason === 'download_without_folder' || reason === 'download_partly_selected') as reason}<p>{scanReasonText(reason)}.</p>{/each}
    {#if receipt.held_by}<p>{tr("Another download already covers this target:")} <a href={receiptHash(receipt.held_by.receipt_id)}>{receipt.held_by.title}</a>{tr(". It is released when that download is imported or fails.")}</p>{/if}
    {#if receipt.status === 'needs_attention'}
      {#if receipt.listed}{@const { download, observed_at } = receipt.listed}
        <p>{providerLabel(receipt.client_name, 'client')} {tr("listed this download at")} {date(observed_at)} as <strong>{download.name}</strong>{download.category ? ` in ${download.category}` : ''}: {statusLabel(download)}.{#if jobReason(download)} {jobReason(download)}.{/if}</p>
      {/if}
      <p>{tr("If the client lists it, choose")} <strong>{tr("It is in the client")}</strong> {tr("and it is imported when it is done. Otherwise release the title, so that it can be downloaded again. Releasing does not change anything in the client.")}</p>
      <div class="actions">
        <button type="button" disabled={retrying || loading} onclick={() => settle('adopt')}>{tr("It is in the client")}</button>
        <button type="button" disabled={retrying || loading} onclick={() => settle('release')}>{tr("Release the title")}</button>
      </div>
    {/if}
    {#if processing?.error_code === 'path_mapping_missing'}<p>The client path needs a mapping. Open <a href={hashFor('download-clients')}>{tr("Remote path mappings in Download clients")}</a>{tr(". Saving the mapping retries this import.")}</p>{/if}
    {#each (processing?.reasons ?? []).filter(reason => reason === 'minimum_free_space' || reason === 'working_folder') as reason}<p>{scanReasonText(reason)}{tr(". See Import policy in")} <a href={hashFor('media-management')}>{tr("Media management")}</a>.</p>{/each}
    {#if retryable}{@const row = retryable}<button type="button" disabled={retrying || loading} onclick={() => retry(row)}>{tr("Retry import")}</button>
      {#if refusedByProfile(row.reasons.concat(row.error_code ?? []))}<button type="button" disabled={retrying || loading} onclick={() => retry(row, true)}>{tr("Import anyway")}</button>{/if}
      <p>{tr("To remove or block this download instead, use its row in")} <a href={hashFor('activity')}>{tr("Queue")}</a>.</p>{/if}
    {#if processing?.import_anyway}<p>{tr("You chose to import this file although the profile refused it.")}</p>{/if}
    {#if episodes.length}
      <section aria-label={tr("Episodes in this download")}>
        <h3>{tr("Episodes in this download")}</h3>
        <ul>
          {#each episodes as { episode, state, reason } (`${episode.season}/${episode.number}`)}
            <li><strong>{state}</strong> · {episodeCode(episode.season, episode.number)}{episode.title ? ` “${episode.title}”` : ''}{#if reason}<small>{reason}</small>{/if}</li>
          {/each}
        </ul>
      </section>
    {/if}
    {#if scan}
      {@const coverage = describeCoverage(scan.coverage)}
      <section aria-label={tr("Files in this download")}>
        <h3>{tr("Files in this download")}</h3>
        {#if coverage}<p>{coverage}</p>{/if}
        <ul>
          {#each scanFiles.slice(0, SCAN_FILES) as file (file.id)}
            {@const reason = scanFileReason(file)}
            <li><strong>{scanFileState(file)}</strong> · {file.relative_path || file.source_path.split('/').pop()}{#if reason}<small>{reason}</small>{/if}</li>
          {/each}
        </ul>
        {#if scanFiles.length > SCAN_FILES || !allFiles}<p>{tr("Only the first")} {Math.min(SCAN_FILES, scanFiles.length)} {tr("files are listed here.")}</p>{/if}
        <p><a href={scanHash(scan.media_type, scan.id)}>Open the scan</a>{#if scan.completed_at !== null && scan.coverage.missing > 0} {tr("to import what is missing once its files are in place")}{/if}.</p>
      </section>
    {/if}
    {#if receipt.not_before}<p>{tr("Next decision after")} {date(receipt.not_before)}.</p>{/if}
    {#if target}
      <p>{targetLabel(target, receipt.target_name)}</p>
      {#if imported}
        <p>{tr("Import history:")} {imported.file.media_type === 'tv' ? tr('Episode') : tr('Movie')} {tr("file")} {imported.file.id} · {imported.destination.split('/').pop()} · {formatBytes(imported.size_bytes)} · {formatInstant(imported.imported_at)}</p>
      {:else if processing?.status === 'imported' && processing.operation_id && !loading && !error}
        <p>{tr("No matching event in the latest")} {HISTORY_DEFAULT_LIMIT} {tr("entries for this target. Check History for the operation below.")}</p>
      {/if}
      <div class="actions">
        <a href={libraryHash(target.media_type, target.media_type === 'tv' ? target.series_id : target.movie_id)}>{target.media_type === 'tv' ? tr('View series files') : tr('View movie files')}</a>
        <a href={hashFor('history')}>{tr("View History")}</a>
      </div>
    {/if}
    <dl>
      <dt>Submission</dt><dd>{receipt.status}</dd>
      {#if processing}
        <dt>{tr("Processing")}</dt><dd>{processing.status}</dd>
        {#if processing.operation_id}<dt>{tr("Import")}</dt><dd>{processing.operation_id}: {processing.import_phase ?? tr('Awaiting status')}</dd>{/if}
        {#if processing.scan_command_id}<dt>{tr("Scan")}</dt><dd>{processing.scan_command_id}</dd>{/if}
      {/if}
      <dt>{tr("Updated")}</dt><dd>{date(processing?.updated_at ?? receipt.updated_at)}</dd>
      <dt>{tr("Receipt")}</dt><dd>{receipt.id}</dd>
      {#if receipt.origin.kind === 'search'}<dt>{tr("Search")}</dt><dd>{receipt.origin.mode} · {receipt.origin.command_id}</dd>{:else}<dt>{tr("Source")}</dt><dd>{tr("RSS")}</dd>{/if}
      <dt>{tr("Indexer")}</dt><dd>{providerLabel(receipt.indexer_name, 'indexer')}<small>{receipt.source.indexer_id} {tr("· revision")} {receipt.source.indexer_revision}</small></dd>
      {#if receipt.source.client_id}<dt>{tr("Client")}</dt><dd>{providerLabel(receipt.client_name, 'client')}<small>{receipt.source.client_id} {tr("· revision")} {receipt.source.client_revision}</small></dd>{/if}
    </dl>
    {#if receipt.client_attempts.length}
      <details><summary>{tr("Download client attempts")}</summary>
        <ol>{#each receipt.client_attempts as attempt (attempt.ordinal)}<li>{clientAttemptLabel(attempt.state)} · {providerLabel(attempt.client_name, 'client')}{attempt.error_code ? ` · ${attempt.error_code}` : ''}<small>{attempt.client_id} {tr("· revision")} {attempt.client_revision}</small></li>{/each}</ol>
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
