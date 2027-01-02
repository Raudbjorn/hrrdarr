<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { onDestroy, tick } from 'svelte';
  import { getFolderRenamePreview, listMoves, listRootFolders, previewMove, readMove, submitMove, validUuid } from './api';
  import type { ApiPage, LibraryItem, MediaDomain, MoveBatch, MoveItem, RootFolder } from './api.generated';
  import { formatBytes } from './backup-view';
  import { BULK_PREVIEW_PAGE_SIZE, LIBRARY_MOVE_CHUNK_SIZE } from './bulk-runner';

  const tr = useTranslation();

  let { domain, active, locked, onwrite, oncomplete }: {
    domain: MediaDomain;
    active: boolean;
    locked: boolean;
    onwrite: (writing: boolean) => void;
    oncomplete: (result: { domain: MediaDomain; commandId: string; owners: number[] }) => void;
  } = $props();
  let panel: HTMLDetailsElement;
  let heading: HTMLElement;
  let open = $state(false), busy = $state(false), loadingRoots = $state(false), loadingHistory = $state(false);
  let folderName = $state(''), suggestion = $state('');
  let owners = $state<LibraryItem[]>([]);
  let roots = $state<ApiPage<RootFolder> | null>(null);
  let root = $state<number | null>(null), naming = $state(false), consent = $state(false);
  let batch = $state<MoveBatch | null>(null), submittedBatches = $state<MoveBatch[]>([]), preview = $state(false), receipt = $state('');
  let pendingOwners = $state<LibraryItem[]>([]);
  let plannedOwners = $state<LibraryItem[]>([]);
  let batchProgress = $state(''), batchSummary = $state(''), stopRequested = $state(false);
  let previewPage = $state(0);
  let history = $state<string[]>([]), selectedReceipt = $state('');
  let error = $state(''), rootError = $state(''), historyError = $state('');
  let alive = true;
  let published = new Set<number>();

  const totalWaves = $derived(Math.max(1, Math.ceil(owners.length / LIBRARY_MOVE_CHUNK_SIZE)));
  const multiBatch = $derived(totalWaves > 1);
  const completedWaveCount = $derived(submittedBatches.length);
  const currentWaveNumber = $derived(Math.min(totalWaves, completedWaveCount + 1));
  const remainingAfterCurrent = $derived(
    preview ? Math.max(0, pendingOwners.length - plannedOwners.length) : pendingOwners.length,
  );
  const allItems = $derived<MoveItem[]>(
    preview ? (batch?.items ?? []) : (submittedBatches.length > 1 ? submittedBatches.flatMap(entry => entry.items) : (batch?.items ?? [])),
  );
  const previewPages = $derived(Math.max(1, Math.ceil(allItems.length / BULK_PREVIEW_PAGE_SIZE)));
  const activePreviewPage = $derived(Math.min(previewPage, previewPages - 1));
  const visibleItems = $derived(
    allItems.slice(activePreviewPage * BULK_PREVIEW_PAGE_SIZE, (activePreviewPage + 1) * BULK_PREVIEW_PAGE_SIZE),
  );
  const ready = $derived(
    preview && allItems.length > 0 && allItems.every(item => item.phase === 'preview' && !item.error_code),
  );
  const pending = $derived(!preview && batch?.items.some(item => ['queued', 'moving'].includes(item.phase)));
  const attention = $derived(batch?.items.some(item => item.phase === 'attention'));
  const queued = $derived(batch?.items.some(item => item.phase === 'queued'));
  const label = $derived(domain === 'tv' ? 'TV series' : 'movies');

  onDestroy(() => { alive = false; });
  $effect(() => {
    if (!active || !open || busy || error || !pending || !receipt) return;
    const id = receipt;
    const timer = setTimeout(() => void observe(id), 2000);
    return () => clearTimeout(timer);
  });

  export async function choose(items: LibraryItem[]) {
    if (busy || !items.length || items.some(item => item.media_type !== domain)) return;
    owners = items.slice();
    root = null;
    naming = false;
    folderName = items.length === 1 ? items[0].path.split('/').at(-1) ?? '' : '';
    suggestion = folderName;
    reset();
    panel.open = true;
    await tick();
    if (alive) heading.focus();
    if (items.length !== 1) return;
    const selection = owners;
    const result = await getFolderRenamePreview(domain, [items[0].id]);
    if (!alive || selection !== owners || busy || batch || !result.ok) return;
    const proposed = result.data.items.find(item => item.existing_path === items[0].path)?.new_path;
    if (proposed && result.data.folder_format) {
      const untouched = folderName === suggestion;
      suggestion = proposed.split('/').at(-1) ?? suggestion;
      if (untouched) { folderName = suggestion; naming = true; }
    }
  }
  function reset() {
    consent = false;
    preview = false;
    batch = null;
    submittedBatches = [];
    pendingOwners = owners.slice();
    plannedOwners = [];
    batchProgress = '';
    batchSummary = '';
    previewPage = 0;
    error = '';
    receipt = '';
    published.clear();
  }
  async function loadRoots(offset = 0) {
    if (loadingRoots) return;
    loadingRoots = true;
    rootError = '';
    root = null;
    if (preview) reset();
    const result = await listRootFolders(domain, offset);
    if (!alive) return;
    loadingRoots = false;
    roots = result.ok ? result.data : null;
    if (!result.ok) rootError = result.error;
  }
  async function reloadHistory() {
    if (loadingHistory) return;
    loadingHistory = true;
    historyError = '';
    const result = await listMoves(domain);
    if (!alive) return;
    loadingHistory = false;
    if (!result.ok) { historyError = result.error; return; }
    history = result.data.filter(validUuid);
    if (!history.includes(selectedReceipt)) selectedReceipt = history[0] ?? '';
  }
  function toggle() {
    open = panel.open;
    if (!open) return;
    if (!roots) void loadRoots();
    void reloadHistory();
  }
  function matches(data: MoveBatch, id?: string) {
    return data.media_type === domain && validUuid(data.id) && (!id || data.id === id) &&
      data.items.length > 0 && data.items.length <= LIBRARY_MOVE_CHUNK_SIZE &&
      new Set(data.items.map(i => i.owner_id)).size === data.items.length;
  }
  function matchesChunk(data: MoveBatch, expected: LibraryItem[]) {
    return matches(data) && data.items.length === expected.length && data.items.every(item =>
      expected.some(owner => owner.id === item.owner_id && (item.phase === 'blocked' || owner.path === item.source)));
  }
  function matchesSubmittedChunk(data: MoveBatch, expected: MoveBatch) {
    return matches(data, expected.id) &&
      data.items.length === expected.items.length &&
      data.items.every(item => expected.items.some(prev => prev.owner_id === item.owner_id));
  }
  async function previewNextWave(preserveSubmitted: boolean) {
    if (locked || busy || root === null || !owners.length) return;
    if (!preserveSubmitted) reset();
    const queue = pendingOwners.length ? pendingOwners : owners.slice();
    const chunk = queue.slice(0, LIBRARY_MOVE_CHUNK_SIZE);
    if (!chunk.length) return;
    busy = true;
    error = '';
    preview = false;
    consent = false;
    previewPage = 0;
    batchProgress = multiBatch
      ? `Previewing move wave ${completedWaveCount + 1} of ${totalWaves} (${chunk.length} folders)…`
      : '';
    const result = await previewMove(domain, {
      owner_ids: chunk.map(item => item.id),
      destination_root_id: root,
      apply_naming: naming,
      ...(owners.length === 1 && !naming ? { folder_name: folderName } : {}),
    });
    if (!alive) return;
    busy = false;
    batchProgress = '';
    if (!result.ok) {
      error = multiBatch ? `Wave ${completedWaveCount + 1} preview failed: ${result.error}` : result.error;
      return;
    }
    if (!matchesChunk(result.data, chunk)) {
      error = 'The preview does not match the selected folders. Reload the library and select them again.';
      return;
    }
    plannedOwners = chunk;
    batch = result.data;
    preview = true;
  }
  function plan() {
    void previewNextWave(false);
  }
  function update(data: MoveBatch) {
    batch = data;
    const completed = data.items.filter(i => i.phase === 'complete' && !published.has(i.owner_id)).map(i => i.owner_id);
    if (completed.length) {
      completed.forEach(id => published.add(id));
      oncomplete({ domain, commandId: data.id, owners: completed });
    }
  }
  async function waitForActiveCapacity(initial: MoveBatch): Promise<{ ok: true; batch: MoveBatch } | { ok: false; error: string }> {
    let current = initial;
    const maxPolls = 180;
    for (let attempt = 0; attempt < maxPolls; attempt++) {
      const activeCount = current.items.filter(i => i.phase === 'queued' || i.phase === 'moving').length;
      if (activeCount === 0) return { ok: true, batch: current };
      if (!alive || stopRequested) {
        return { ok: false, error: 'Stopped waiting for the active move wave. Wait for active moves to finish, then preview the next wave.' };
      }
      batchProgress = `Waiting for wave ${submittedBatches.length} of ${totalWaves} (${activeCount} folders still active before next wave)…`;
      await new Promise(resolve => setTimeout(resolve, 2000));
      if (!alive || stopRequested) {
        return { ok: false, error: 'Stopped waiting for the active move wave. Wait for active moves to finish, then preview the next wave.' };
      }
      const next = await readMove(domain, current.id);
      if (!alive) return { ok: false, error: '' };
      if (!next.ok || !matches(next.data, current.id)) {
        return { ok: false, error: (next.ok ? 'Unexpected move receipt.' : next.error) + ' Check this receipt before previewing the next wave.' };
      }
      current = next.data;
      update(current);
    }
    return { ok: false, error: 'The current move wave is still running. Refresh its receipt and preview the next wave once it completes.' };
  }
  async function submitAllChunks() {
    if (busy || locked || !consent || !ready || !batch) return;
    if (!multiBatch) {
      await observe(batch.id, 'submit');
      return;
    }
    const target = batch;
    const waveOwners = plannedOwners.slice();
    preview = false;
    consent = false;
    busy = true;
    stopRequested = false;
    error = '';
    onwrite(true);
    batchProgress = `Submitting move wave ${completedWaveCount + 1} of ${totalWaves}…`;
    const result = await submitMove(domain, { preview_id: target.id, confirm: true });
    if (!alive) { onwrite(false); return; }
    if (!result.ok || !matchesSubmittedChunk(result.data, target)) {
      onwrite(false);
      busy = false;
      batchProgress = '';
      error = `Wave ${completedWaveCount + 1} (${target.id}): ${result.ok ? 'Unexpected move receipt.' : result.error} ${pendingOwners.length} folders remain unsubmitted.`;
      void reloadHistory();
      return;
    }
    const movedIds = new Set(waveOwners.map(o => o.id));
    pendingOwners = pendingOwners.filter(o => !movedIds.has(o.id));
    plannedOwners = [];
    submittedBatches = [...submittedBatches, result.data];
    receipt = result.data.id;
    update(result.data);
    const totalMoved = submittedBatches.reduce((n, b) => n + b.items.length, 0);
    if (pendingOwners.length > 0) {
      const settled = await waitForActiveCapacity(result.data);
      if (!alive) { onwrite(false); return; }
      if (!settled.ok) {
        onwrite(false);
        busy = false;
        batchProgress = '';
        batchSummary = `Queued ${submittedBatches.length} of ${totalWaves} move waves (${totalMoved} folders). ${pendingOwners.length} folders remain unsubmitted.`;
        error = settled.error;
        void reloadHistory();
        return;
      }
      submittedBatches = [...submittedBatches.slice(0, -1), settled.batch];
      onwrite(false);
      busy = false;
      batchProgress = '';
      batchSummary = `Completed wave ${submittedBatches.length} of ${totalWaves} (${totalMoved} folders). Review and confirm the next wave (${pendingOwners.length} folders remaining).`;
      void reloadHistory();
      await previewNextWave(true);
      return;
    }
    onwrite(false);
    busy = false;
    batchProgress = '';
    batchSummary = `Queued ${submittedBatches.length} of ${totalWaves} move batches (${totalMoved} folders). Open any receipt in Recent move receipts to track progress.`;
    void reloadHistory();
  }
  async function observe(id: string, action?: 'cancel' | 'retry' | 'submit') {
    if (busy || !validUuid(id) || (action && locked)) return;
    if (action === 'submit' && (!consent || !ready || batch?.id !== id)) return;
    if (action === 'retry' && !await confirmAction('Retry all folders needing attention after checking the source, destination and recovery locations?')) return;
    if (action === 'cancel' && !await confirmAction('Cancel queued folders? Transfers already moving will continue.')) return;
    if (id !== receipt) reset();
    receipt = id;
    preview = consent = false;
    busy = true;
    error = '';
    if (action) onwrite(true);
    const result = action === 'submit' ? await submitMove(domain, { preview_id: id, confirm: true }) : await readMove(domain, id, action);
    if (action) onwrite(false);
    if (!alive) return;
    busy = false;
    if (!result.ok || !matches(result.data, id)) {
      error = (result.ok ? 'Unexpected move receipt.' : result.error) + (action ? ' Check this receipt before taking further action.' : '');
      return;
    }
    submittedBatches = [result.data];
    if (action === 'submit') pendingOwners = [];
    update(result.data);
    if (action) void reloadHistory();
  }
</script>

<details bind:this={panel} ontoggle={toggle}>
  <summary>Folder moves and receipts</summary>
  <section aria-label={tr("Library folder moves")} aria-busy={busy}>
    <h2 tabindex="-1" bind:this={heading}>{tr("Move")} {label}</h2>
    {#if !owners.length}
      <p>{tr("Choose Move folder on a title, or select titles across library pages and choose Move selected folders.")}</p>
    {:else}
      <p>
        {tr("Selected")} {label}: {owners.length}
        {#if owners.length <= 10}({owners.map(item => item.title).join(', ')})
        {:else}({owners.slice(0, 5).map(item => item.title).join(', ')}, … +{owners.length - 5} {tr('more')}){/if}
      </p>
      {#if owners.length > LIBRARY_MOVE_CHUNK_SIZE}
        <p role="note">{tr('This selection will execute in {0} batches of up to {1} folders.', { 0: String(Math.ceil(owners.length / LIBRARY_MOVE_CHUNK_SIZE)), 1: String(LIBRARY_MOVE_CHUNK_SIZE) })}</p>
      {/if}
      <fieldset disabled={busy || locked || loadingRoots}>
        <legend>{tr("Destination")}</legend>
        {#if loadingRoots}<p role="status">{tr("Loading root folders…")}</p>
        {:else if rootError}<p role="alert">{rootError}</p>
        {:else if roots?.items.length}
          <label>{tr("Destination root")}
            <select bind:value={root} onchange={reset}>
              <option value={null}>{tr("Choose a folder")}</option>
              {#each roots.items as folder (folder.id)}
                <option value={folder.id} disabled={folder.media_type !== domain || folder.accessible === false || folder.writable === false}>{folder.path}</option>
              {/each}
            </select>
          </label>
          {#if roots.total > roots.limit}
            <button disabled={!roots.offset} onclick={() => loadRoots(Math.max(0, roots!.offset - roots!.limit))}>{tr("Previous roots")}</button>
            <button disabled={roots.offset + roots.limit >= roots.total} onclick={() => loadRoots(roots!.offset + roots!.limit)}>{tr("Next roots")}</button>
          {/if}
        {:else}<p>{tr("No destination roots. Add a writable root for")} {label} {tr("in Media Management.")}</p>{/if}
        <button onclick={() => loadRoots()}>{tr("Reload roots")}</button>
        <label><input type="checkbox" checked={naming} onchange={event => {
          naming = event.currentTarget.checked;
          folderName = naming ? suggestion : owners[0].path.split('/').at(-1) ?? '';
          reset();
        }} /> {tr("Use configured folder naming")}</label>
        {#if owners.length === 1}
          <label>{tr("Destination folder name")}
            <input bind:value={folderName} oninput={() => { naming = false; reset(); }} />
          </label>
        {/if}
        <button disabled={root === null || (owners.length === 1 && !folderName.trim())} onclick={plan}>{tr("Preview move")}</button>
      </fieldset>
      {#if locked && !busy}<p>{tr("Finish pending edits before moving folders.")}</p>{/if}
    {/if}
    {#if busy}
      <p role="status">{batchProgress || tr("Checking folder move…")}</p>
      {#if multiBatch}<button type="button" disabled={stopRequested} onclick={() => { stopRequested = true; }}>{tr('Stop after current batch')}</button>{/if}
    {/if}
    {#if batchSummary}<p role="status">{batchSummary}</p>{/if}
    {#if error}<p role="alert">{tr(error)}</p>{/if}
    {#if receipt}
      <p>{tr("Move receipt")} <code>{receipt}</code></p>
      <button disabled={busy} onclick={() => observe(receipt)}>{tr("Refresh receipt")}</button>
    {/if}
    {#if multiBatch && !preview && !busy && pendingOwners.length > 0 && root !== null}
      <p role="status">{tr('{0} folders remain unsubmitted.', { 0: String(pendingOwners.length) })}</p>
      <button type="button" disabled={locked} onclick={() => void previewNextWave(true)}>
        {tr('Preview next wave ({0} remaining)', { 0: String(pendingOwners.length) })}
      </button>
    {/if}
    {#if allItems.length}
      <h3>
        {preview ? tr('Move preview') : tr('Folder status')}{multiBatch
          ? preview
            ? ` (wave ${currentWaveNumber} of ${totalWaves} · ${allItems.length} folders${remainingAfterCurrent ? ` · ${remainingAfterCurrent} remaining` : ''})`
            : ` (${submittedBatches.length} of ${totalWaves} batches · ${allItems.length} folders)`
          : ''}
      </h3>
      <ul aria-live="polite">
        {#each visibleItems as item (item.owner_id)}
          <li><strong>#{item.owner_id} · {item.phase}</strong> · {item.file_count} {tr("files ·")} {formatBytes(item.bytes)}
            <div>{tr("From")} <code>{item.source || 'Unavailable'}</code></div>
            <div>To <code>{item.destination || 'Unavailable'}</code></div>
            {#if item.recovery}<p>{tr("Cross-device copy. The destination needs free space for the copy. After publication the original remains at")} <code>{item.recovery}</code>.</p>{/if}
            {#if item.error_code}<strong>{item.error_code === 'already_in_folder'
              ? (domain === 'tv' ? tr('The series is already in this folder.') : tr('The movie is already in this folder.'))
              : item.error_code === 'source_destination_or_activity_conflict'
                ? tr('Check both folder paths, existing files and active file operations.')
                : item.error_code}</strong>{/if}
          </li>
        {/each}
      </ul>
      {#if previewPages > 1}
        <div class="pager">
          <button type="button" disabled={activePreviewPage === 0} onclick={() => { previewPage = Math.max(0, activePreviewPage - 1); }}>{tr('Previous move items')}</button>
          <span>{tr('Page')} {activePreviewPage + 1} {tr('of')} {previewPages}</span>
          <button type="button" disabled={activePreviewPage + 1 >= previewPages} onclick={() => { previewPage = Math.min(previewPages - 1, activePreviewPage + 1); }}>{tr('Next move items')}</button>
        </div>
      {/if}
      {#if preview}
        {#if ready}
          <p>{tr("This preview expires in 15 minutes. Each folder moves independently once queued.")}</p>
          <label><input type="checkbox" bind:checked={consent} disabled={busy || locked} /> {tr("I confirm all source and destination paths shown above.")}</label>
          <button disabled={busy || locked || !consent} onclick={submitAllChunks}>{tr("Confirm folder move")}</button>
        {:else}<p role="alert">{tr("No folders queued. Resolve the blocked paths, collisions or active file operations, then preview again.")}</p>{/if}
      {:else if batch}
        {#if batch.items.some(i => i.phase === 'preview')}<p role="status">{tr("This preview has not been queued. Generate a new preview before confirming.")}</p>{/if}
        {#if pending}<p role="status">{tr("Watching this receipt. Moving folders cannot be cancelled.")}</p>{/if}
        {#if queued}<button disabled={busy || locked || !!error} onclick={() => observe(receipt, 'cancel')}>{tr("Cancel queued folders")}</button>{/if}
        {#if attention}
          <p role="alert">{tr("Check the source, destination and any recovery location. Preserve existing copies and resolve the conflict before retrying.")}</p>
          <button disabled={busy || locked || !!error} onclick={() => observe(receipt, 'retry')}>{tr("Retry folders needing attention")}</button>
        {/if}
      {/if}
    {/if}
    <h3>{tr("Recent move receipts")}</h3>
    {#if historyError}<p role="alert">{historyError}</p>{/if}
    {#if history.length}
      <label>{tr("Move batch")}
        <select bind:value={selectedReceipt} disabled={busy || loadingHistory}>
          {#each history as id (id)}<option value={id}>{id}</option>{/each}
        </select>
      </label>
      <button disabled={busy || loadingHistory || !selectedReceipt} onclick={() => observe(selectedReceipt)}>{tr("Open receipt")}</button>
    {:else if !loadingHistory && !historyError}<p>{tr("No recorded moves for")} {label}.</p>{/if}
    <button disabled={busy || loadingHistory} onclick={reloadHistory}>{tr("Reload move history")}</button>
  </section>
</details>

<style>
  section, fieldset { min-width: 0; overflow-wrap: anywhere; }
  label, li { display: block; margin-block: 0.6rem; }
  select { max-width: 100%; }
  code { white-space: pre-wrap; }
  .pager { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; margin-block: 0.5rem; }
</style>
