<script lang="ts">
  import { useTranslation } from './i18n';
  import { onDestroy, tick } from 'svelte';
  import { getFolderRenamePreview, listMoves, listRootFolders, previewMove, readMove, submitMove, validUuid } from './api';
  import type { ApiPage, LibraryItem, MediaDomain, MoveBatch, MoveItem, RootFolder } from './api.generated';
  import { formatBytes } from './backup-view';
  import { BULK_PREVIEW_PAGE_SIZE, LIBRARY_MOVE_CHUNK_SIZE, chunkArray } from './bulk-runner';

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
  let batch = $state<MoveBatch | null>(null), chunkBatches = $state<MoveBatch[]>([]), preview = $state(false), receipt = $state('');
  let batchProgress = $state(''), batchSummary = $state(''), stopRequested = $state(false);
  let previewPage = $state(0);
  let history = $state<string[]>([]), selectedReceipt = $state('');
  let error = $state(''), rootError = $state(''), historyError = $state('');
  let alive = true;
  let published = new Set<number>();

  const multiBatch = $derived(chunkBatches.length > 1);
  const allItems = $derived<MoveItem[]>(
    multiBatch ? chunkBatches.flatMap(entry => entry.items) : (batch?.items ?? []),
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
    chunkBatches = [];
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
  async function plan() {
    if (locked || busy || root === null || !owners.length) return;
    reset();
    busy = true;
    const chunks = chunkArray(owners, LIBRARY_MOVE_CHUNK_SIZE);
    const planned: MoveBatch[] = [];
    for (let i = 0; i < chunks.length; i++) {
      const chunk = chunks[i];
      if (chunks.length > 1) {
        batchProgress = `Previewing move batch ${i + 1} of ${chunks.length} (${i * LIBRARY_MOVE_CHUNK_SIZE} of ${owners.length})…`;
      }
      const result = await previewMove(domain, {
        owner_ids: chunk.map(item => item.id),
        destination_root_id: root,
        apply_naming: naming,
        ...(owners.length === 1 && !naming ? { folder_name: folderName } : {}),
      });
      if (!alive) return;
      if (!result.ok) {
        busy = false;
        batchProgress = '';
        error = chunks.length > 1 ? `Batch ${i + 1} preview failed: ${result.error}` : result.error;
        return;
      }
      if (!matchesChunk(result.data, chunk)) {
        busy = false;
        batchProgress = '';
        error = 'The preview does not match the selected folders. Reload the library and select them again.';
        return;
      }
      planned.push(result.data);
    }
    busy = false;
    batchProgress = '';
    chunkBatches = planned;
    batch = planned[0] ?? null;
    preview = true;
  }
  function update(data: MoveBatch) {
    batch = data;
    const completed = data.items.filter(i => i.phase === 'complete' && !published.has(i.owner_id)).map(i => i.owner_id);
    if (completed.length) {
      completed.forEach(id => published.add(id));
      oncomplete({ domain, commandId: data.id, owners: completed });
    }
  }
  async function submitAllChunks() {
    if (busy || locked || !consent || !ready || !chunkBatches.length) return;
    if (chunkBatches.length === 1 && batch) {
      await observe(batch.id, 'submit');
      return;
    }
    const pendingBatches = [...chunkBatches];
    preview = false;
    consent = false;
    busy = true;
    stopRequested = false;
    error = '';
    batchSummary = '';
    onwrite(true);
    const submitted: MoveBatch[] = [];
    const failures: string[] = [];
    for (let i = 0; i < pendingBatches.length; i++) {
      if (!alive || stopRequested) {
        failures.push(`Stopped before batch ${i + 1} of ${pendingBatches.length}.`);
        break;
      }
      const target = pendingBatches[i];
      batchProgress = `Submitting move batch ${i + 1} of ${pendingBatches.length}…`;
      const result = await submitMove(domain, { preview_id: target.id, confirm: true });
      if (!alive) { onwrite(false); return; }
      if (!result.ok || !matchesSubmittedChunk(result.data, target)) {
        const msg = result.ok ? 'Unexpected move receipt.' : result.error;
        failures.push(`Batch ${i + 1} (${target.id}): ${msg}`);
        if (!result.ok && (!result.status || result.status >= 500)) {
          failures.push('Stopped because batch outcome is unknown. Check recent move receipts before retrying.');
          break;
        }
        continue;
      }
      submitted.push(result.data);
      update(result.data);
    }
    onwrite(false);
    busy = false;
    batchProgress = '';
    chunkBatches = submitted;
    if (submitted.length) {
      receipt = submitted[submitted.length - 1].id;
      batch = submitted[submitted.length - 1];
      batchSummary = `Queued ${submitted.length} of ${pendingBatches.length} move batches (${submitted.reduce((n, b) => n + b.items.length, 0)} folders). Open any receipt in Recent move receipts to track progress.`;
    }
    if (failures.length) error = failures.join(' ');
    void reloadHistory();
  }
  async function observe(id: string, action?: 'cancel' | 'retry' | 'submit') {
    if (busy || !validUuid(id) || (action && locked)) return;
    if (action === 'submit' && (!consent || !ready || batch?.id !== id)) return;
    if (action === 'retry' && !window.confirm('Retry all folders needing attention after checking the source, destination and recovery locations?')) return;
    if (action === 'cancel' && !window.confirm('Cancel queued folders? Transfers already moving will continue.')) return;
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
    chunkBatches = [result.data];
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
    {#if allItems.length}
      <h3>{preview ? tr('Move preview') : tr('Folder status')}{multiBatch ? ` (${chunkBatches.length} batches · ${allItems.length} folders)` : ''}</h3>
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
