<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { useTranslation } from './i18n';
  import InteractiveImportFolderView from './InteractiveImportFolderView.svelte';
  import InteractiveImportRowEditors from './InteractiveImportRowEditors.svelte';
  import {
    createManualImportCommands,
    getCustomFormatSchema,
    getLibrary,
    listImportFolder,
    listLibrary,
    listQualityDefinitions,
    listSeasonEpisodes,
    previewManualImport,
    queueFacts,
    reconcileManualImports,
  } from './api';
  import type {
    CommandPriority,
    Episode,
    LibraryItem,
    MediaDomain,
    Mode,
  } from './api.generated';
  import { fileMetadataCatalogs, type FileMetadataCatalogs } from './file-metadata-draft';
  import { unresolvedWrites } from './unresolved-writes';
  import { libraryHash } from './routes';
  import {
    MAX_INTERACTIVE_IMPORT_BATCH,
    addRecentFolder,
    buildInteractiveImportRequest,
    classifyReconciliation,
    deleteRecentFolder,
    extractReleaseGroup,
    isDefiniteAdmissionRejection,
    loadPendingBatch,
    loadSavedFolders,
    normalizeFolderPath,
    persistPendingBatch,
    persistSavedFolders,
    resolveLanguageIds,
    resolveQualityId,
    rowValidationErrors,
    toggleFavorite,
    type InteractiveImportOwnerContext,
    type InteractiveImportRow,
    type PendingInteractiveBatch,
    type SavedImportFolders,
  } from './interactive-import-state';

  const tr = useTranslation();

  let {
    domain: initialDomain = 'tv',
    allowDomainSwitch = true,
    initialFolder = '',
    initialOwner = null,
    downloadId = null,
    title = '',
    onclose,
    oncomplete = () => {},
  }: {
    domain?: MediaDomain;
    allowDomainSwitch?: boolean;
    initialFolder?: string;
    initialOwner?: InteractiveImportOwnerContext | null;
    downloadId?: string | null;
    title?: string;
    onclose: () => void;
    oncomplete?: (summary: { domain: MediaDomain; count: number; operationIds: string[] }) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let domain = $state<MediaDomain>(untrack(() => initialOwner?.domain ?? initialDomain));
  let step = $state<'folder' | 'files'>('folder');
  let folderPath = $state(untrack(() => initialFolder));
  let activeFolder = $state('');
  let folders = $state<SavedImportFolders>({ recent: [], favorites: [] });

  let loading = $state(false);
  let importing = $state(false);
  let reconciling = $state(false);
  let error = $state('');
  let notice = $state('');
  let filterTerm = $state('');
  let ownerSearch = $state('');
  let ownerSearchBusy = $state(false);
  let libraryTotal = $state(0);
  let transferMode = $state<Mode>('copy');
  let priority = $state<CommandPriority>('normal');
  let pendingBatch = $state<PendingInteractiveBatch | null>(null);

  let catalogs = $state.raw<FileMetadataCatalogs | null>(null);
  let libraryItems = $state.raw<LibraryItem[]>([]);
  let seriesSeasons = $state<Record<number, number[]>>({});
  let seriesEpisodes = $state<Record<string, Episode[]>>({});
  let rows = $state<InteractiveImportRow[]>([]);

  let alive = true;
  let loadEpoch = 0;

  const canSwitchDomain = $derived(allowDomainSwitch && !downloadId && !pendingBatch);
  const currentRouteHash = () =>
    typeof location !== 'undefined' && location.hash.startsWith('#/') ? location.hash : libraryHash(domain);
  const visibleRows = $derived.by(() => {
    const q = filterTerm.trim().toLowerCase();
    if (!q) return rows;
    return rows.filter(
      row =>
        row.file.relative_path.toLowerCase().includes(q) ||
        row.ownerTitle.toLowerCase().includes(q) ||
        row.releaseGroup.toLowerCase().includes(q),
    );
  });
  const selectedRows = $derived(
    rows.filter(r => r.selected && r.status !== 'queued' && r.status !== 'imported' && r.status !== 'uncertain'),
  );
  const overBatchCap = $derived(selectedRows.length > MAX_INTERACTIVE_IMPORT_BATCH);
  const allVisibleSelected = $derived(
    visibleRows.length > 0 &&
      visibleRows.every(r => r.selected || r.status === 'queued' || r.status === 'imported' || r.status === 'uncertain'),
  );
  const currentFavorite = $derived(!!activeFolder && folders.favorites.includes(activeFolder));

  function mergeLibraryItems(incoming: readonly LibraryItem[]) {
    if (!incoming.length) return;
    const byId = new Map(libraryItems.map(item => [item.id, item]));
    for (const item of incoming) byId.set(item.id, item);
    libraryItems = [...byId.values()].sort((a, b) => a.title.localeCompare(b.title));
  }

  function setPendingBatch(next: PendingInteractiveBatch | null): boolean {
    if (next && next.operations.length) {
      if (!persistPendingBatch(next)) return false;
      pendingBatch = next;
      unresolvedWrites.record({
        key: 'interactive-import-batch',
        requestId: next.operations[0].operationId,
        kind: 'import',
        summary: `Interactive import batch admission outcome unknown (${next.operations.length} file${next.operations.length === 1 ? '' : 's'}).`,
        routeHash: currentRouteHash(),
        onReconcile: () => {
          if (alive) void reconcilePending();
        },
      });
      return true;
    }
    pendingBatch = null;
    persistPendingBatch(null);
    unresolvedWrites.resolve('interactive-import-batch');
    return true;
  }

  function saveFolders(next: SavedImportFolders) {
    folders = next;
    persistSavedFolders(next);
  }

  function handleToggleFavorite(path: string) {
    saveFolders(toggleFavorite(folders, path));
  }

  function handleRemoveRecent(path: string) {
    saveFolders(deleteRecentFolder(folders, path));
  }

  async function ensureCatalogsAndLibrary(scope: MediaDomain): Promise<FileMetadataCatalogs | null> {
    const [definitions, schema, firstLib] = await Promise.all([
      listQualityDefinitions(scope),
      getCustomFormatSchema(scope),
      listLibrary(scope, 0, { limit: 200 }),
    ]);
    if (!alive) return null;
    if (firstLib.ok) {
      const collected = [...firstLib.data.items];
      libraryTotal = firstLib.data.total;
      let offset = firstLib.data.items.length;
      for (let page = 1; page < 50 && offset < firstLib.data.total && firstLib.data.items.length > 0; page++) {
        const more = await listLibrary(scope, offset, { limit: 200 });
        if (!alive) return null;
        if (!more.ok || !more.data.items.length) break;
        collected.push(...more.data.items);
        offset += more.data.items.length;
      }
      const byId = new Map(collected.map(item => [item.id, item]));
      libraryItems = [...byId.values()].sort((a, b) => a.title.localeCompare(b.title));
    }
    if (definitions.ok && schema.ok) {
      const parsed = fileMetadataCatalogs(scope, definitions.data, schema.data);
      if (parsed.ok) {
        catalogs = parsed.data;
        return parsed.data;
      }
    }
    catalogs = null;
    return null;
  }

  async function searchLibraryTitles() {
    const q = ownerSearch.trim();
    if (!q || ownerSearchBusy) return;
    ownerSearchBusy = true;
    const res = await listLibrary(domain, 0, { limit: 50, q });
    ownerSearchBusy = false;
    if (!alive) return;
    if (res.ok) {
      mergeLibraryItems(res.data.items);
      notice = res.data.items.length
        ? `Loaded ${res.data.items.length} matching ${domain === 'tv' ? 'series' : 'movies'} for "${q}".`
        : `No library ${domain === 'tv' ? 'series' : 'movies'} matched "${q}".`;
    } else {
      error = res.error;
    }
  }

  async function loadSeriesSeasons(seriesId: number): Promise<number[]> {
    if (seriesSeasons[seriesId]) return seriesSeasons[seriesId];
    const detail = await getLibrary('tv', seriesId);
    if (!alive || !detail.ok) return [];
    const nums = (detail.data.seasons ?? []).map(s => s.number).sort((a, b) => a - b);
    seriesSeasons = { ...seriesSeasons, [seriesId]: nums };
    return nums;
  }

  async function loadSeasonEpisodesCached(seriesId: number, season: number): Promise<Episode[]> {
    const cacheKey = `${seriesId}:${season}`;
    if (seriesEpisodes[cacheKey]) return seriesEpisodes[cacheKey];
    const page = await listSeasonEpisodes(seriesId, season);
    if (!alive || !page.ok) return [];
    const list = page.data.items.filter(ep => ep.series_id === seriesId && ep.season === season);
    seriesEpisodes = { ...seriesEpisodes, [cacheKey]: list };
    return list;
  }

  async function openFolder(rawPath: string) {
    const clean = normalizeFolderPath(rawPath);
    if (!clean) {
      error = 'Enter an absolute server folder path (for example /downloads/completed).';
      return;
    }
    const token = ++loadEpoch;
    const scope = domain;
    loading = true;
    error = '';
    notice = '';
    folderPath = clean;

    const [cat, listing] = await Promise.all([
      ensureCatalogsAndLibrary(scope),
      listImportFolder(scope, clean),
    ]);
    if (!alive || token !== loadEpoch) return;
    if (!listing.ok) {
      loading = false;
      error = listing.error;
      return;
    }

    activeFolder = listing.data.path;
    saveFolders(addRecentFolder(folders, listing.data.path));

    const libById = new Map(libraryItems.map(item => [item.id, item]));
    const parsedRows = await Promise.all(
      listing.data.files.map(async (file): Promise<InteractiveImportRow> => {
        const stem = file.name.replace(/\.[^.]+$/, '');
        const parsed = await queueFacts(scope, stem);
        let ownerId: number | null = initialOwner && initialOwner.domain === scope ? initialOwner.id : null;
        let ownerTitle = initialOwner && initialOwner.domain === scope ? initialOwner.title : '';
        let ownerPath = initialOwner && initialOwner.domain === scope ? initialOwner.path : '';
        let season: number | null = null;
        let episodeIds: number[] = [];
        let parsedQualityName: string | null = null;
        let parsedLanguages: string[] = [];
        let matchNote = '';
        let releaseType: number | null = null;

        if (parsed.ok) {
          const data = parsed.data;
          parsedQualityName = data.parsed?.quality_name ?? null;
          parsedLanguages = data.parsed?.languages ?? [];
          if (scope === 'movies' && 'movie' in data && data.movie) {
            const changedOwner = ownerId !== data.movie.id;
            ownerId = data.movie.id;
            ownerTitle = data.movie.year ? `${data.movie.title} (${data.movie.year})` : data.movie.title;
            const libEntry = libById.get(data.movie.id);
            ownerPath = libEntry?.path ?? (changedOwner ? '' : ownerPath);
            matchNote = `Matched ${ownerTitle}`;
          } else if (scope === 'tv' && 'series' in data && data.series) {
            const changedOwner = ownerId !== data.series.id;
            ownerId = data.series.id;
            ownerTitle = data.series.title;
            const libEntry = libById.get(data.series.id);
            ownerPath = libEntry?.path ?? (changedOwner ? '' : ownerPath);
            if (data.episodes.length > 0) {
              season = data.episodes[0].season;
              episodeIds = data.episodes.map(ep => ep.id);
              releaseType = data.episodes.length > 1 ? 2 : 1;
              matchNote = `Matched ${ownerTitle} (${data.episodes.map(e => `S${String(e.season).padStart(2, '0')}E${String(e.number).padStart(2, '0')}`).join(', ')})`;
            } else {
              matchNote = `Matched series ${ownerTitle}; select season and episode(s)`;
            }
          }
        }

        if (ownerId !== null && !ownerPath) {
          const fetched = await getLibrary(scope, ownerId);
          if (fetched.ok) {
            ownerPath = fetched.data.path;
            ownerTitle = fetched.data.title;
            mergeLibraryItems([fetched.data]);
          }
        }

        const qualityId = cat ? resolveQualityId(parsedQualityName, cat.qualities) : null;
        const languageIds = cat ? resolveLanguageIds(parsedLanguages, cat.languages) : [];
        const releaseGroup = extractReleaseGroup(file.name);
        const retainedOp = pendingBatch?.operations.find(op => op.key === file.path) ?? null;

        const row: InteractiveImportRow = {
          key: file.path,
          file,
          selected: retainedOp ? false : ownerId !== null && (scope === 'movies' || episodeIds.length > 0),
          parsedQualityName,
          parsedLanguages,
          parsedReleaseGroup: releaseGroup,
          matchNote,
          ownerId,
          ownerTitle,
          ownerPath,
          season,
          episodeIds,
          qualityId,
          languageIds,
          releaseGroup,
          indexerFlags: 0,
          releaseType,
          replaceExisting: false,
          selectionGen: 0,
          status: retainedOp ? 'uncertain' : 'ready',
          operationId: retainedOp?.operationId ?? null,
          statusMessage: retainedOp ? 'Admission outcome unknown. Reconcile before re-authorizing.' : '',
        };
        return row;
      }),
    );

    if (!alive || token !== loadEpoch) return;

    if (scope === 'tv') {
      const seriesIds = [...new Set(parsedRows.flatMap(r => (r.ownerId !== null ? [r.ownerId] : [])))];
      await Promise.all(seriesIds.map(id => loadSeriesSeasons(id)));
      const seasonPairs = [...new Set(parsedRows.flatMap(r => (r.ownerId !== null && r.season !== null ? [`${r.ownerId}:${r.season}`] : [])))];
      await Promise.all(
        seasonPairs.map(pair => {
          const [sid, snum] = pair.split(':').map(Number);
          return loadSeasonEpisodesCached(sid, snum);
        }),
      );
      if (!alive || token !== loadEpoch) return;
    }

    rows = parsedRows;
    step = 'files';
    loading = false;
    notice = parsedRows.length
      ? `Found ${parsedRows.length} media ${parsedRows.length === 1 ? 'file' : 'files'} in ${activeFolder}.`
      : `No supported media files found in ${activeFolder}.`;
  }

  function updateRow(key: string, patch: Partial<InteractiveImportRow>) {
    rows = rows.map(row => (row.key === key ? { ...row, ...patch } : row));
  }

  async function pickOwner(key: string, ownerId: number | null) {
    const current = rows.find(r => r.key === key);
    const nextGen = (current?.selectionGen ?? 0) + 1;
    if (ownerId === null) {
      updateRow(key, { ownerId: null, ownerTitle: '', ownerPath: '', season: null, episodeIds: [], selectionGen: nextGen });
      return;
    }
    const existing = libraryItems.find(item => item.id === ownerId);
    let ownerTitle = existing?.title ?? '';
    let ownerPath = existing?.path ?? '';
    updateRow(key, { ownerId, ownerTitle, ownerPath, season: null, episodeIds: [], selectionGen: nextGen });
    if (!ownerPath) {
      const detail = await getLibrary(domain, ownerId);
      const afterDetail = rows.find(r => r.key === key);
      if (!alive || !afterDetail || afterDetail.ownerId !== ownerId || afterDetail.selectionGen !== nextGen) return;
      if (detail.ok) {
        ownerTitle = detail.data.title;
        ownerPath = detail.data.path;
        mergeLibraryItems([detail.data]);
        updateRow(key, { ownerTitle, ownerPath });
      }
    }
    if (domain === 'tv') {
      const seasons = await loadSeriesSeasons(ownerId);
      const afterSeasons = rows.find(r => r.key === key);
      if (!alive || !afterSeasons || afterSeasons.ownerId !== ownerId || afterSeasons.selectionGen !== nextGen) return;
      if (seasons.length === 1) {
        await pickSeason(key, ownerId, seasons[0]);
      }
    }
  }

  async function pickSeason(key: string, ownerId: number | null, season: number | null) {
    const current = rows.find(r => r.key === key);
    updateRow(key, { season, episodeIds: [], selectionGen: (current?.selectionGen ?? 0) + 1 });
    if (ownerId !== null && season !== null) {
      await loadSeasonEpisodesCached(ownerId, season);
    }
  }

  function toggleAllVisible(checked: boolean) {
    const keys = new Set(visibleRows.map(r => r.key));
    rows = rows.map(r =>
      keys.has(r.key) && r.status !== 'queued' && r.status !== 'imported' && r.status !== 'uncertain'
        ? { ...r, selected: checked }
        : r,
    );
  }

  function selectFirstBatchCap() {
    let remaining = MAX_INTERACTIVE_IMPORT_BATCH;
    rows = rows.map(r => {
      if (r.status === 'queued' || r.status === 'imported' || r.status === 'uncertain') return r;
      if (!r.selected) return r;
      if (remaining > 0) {
        remaining--;
        return r;
      }
      return { ...r, selected: false };
    });
  }

  async function reconcilePending() {
    if (!pendingBatch || reconciling) return;
    reconciling = true;
    error = '';
    const batch = pendingBatch;
    const response = await reconcileManualImports(batch.operations.map(op => op.operationId));
    reconciling = false;
    if (!alive) return;
    if (!response.ok) {
      error = `${response.error} Pending operation IDs remain retained; retry reconciliation before authorizing another import.`;
      return;
    }
    const outcomes = classifyReconciliation(batch, response.data);
    let activeCount = 0, completeCount = 0, notAdmittedCount = 0, recoveryCount = 0;
    const completedIds: string[] = [];
    for (const out of outcomes) {
      if (out.category === 'complete') { completeCount++; completedIds.push(out.operationId); }
      else if (out.category === 'active') activeCount++;
      else if (out.category === 'recovery') recoveryCount++;
      else notAdmittedCount++;
      updateRow(out.key, {
        status: out.status,
        selected: out.selected,
        operationId: out.keepOperationId ? out.operationId : null,
        statusMessage: out.statusMessage,
      });
    }
    setPendingBatch(null);
    notice = `Reconciled ${batch.operations.length} operation(s): ${completeCount} complete, ${activeCount} queued/running, ${notAdmittedCount} not queued, ${recoveryCount} needing recovery.`;
    if (completeCount > 0 || activeCount > 0) {
      oncomplete({ domain: batch.domain, count: completeCount + activeCount, operationIds: completedIds });
    }
  }

  async function submitBatch() {
    if (importing || reconciling || pendingBatch || !selectedRows.length) return;
    error = '';
    notice = '';

    if (selectedRows.length > MAX_INTERACTIVE_IMPORT_BATCH) {
      error = `Select at most ${MAX_INTERACTIVE_IMPORT_BATCH} files per import batch (currently ${selectedRows.length} selected).`;
      return;
    }

    const invalid = selectedRows.filter(row => rowValidationErrors(domain, row).length > 0);
    if (invalid.length) {
      error = `${invalid.length} selected ${invalid.length === 1 ? 'file is' : 'files are'} incomplete. Review the highlighted issues before importing.`;
      return;
    }
    if (
      selectedRows.some(r => r.replaceExisting) &&
      !window.confirm('Replace existing files for checked rows? Originals are preserved until commit and retired per recycle bin settings.')
    ) {
      return;
    }

    importing = true;
    const operationIds: string[] = [];
    const previewedOps: PendingInteractiveBatch['operations'] = [];
    const failedMessages: string[] = [];

    for (const row of selectedRows) {
      const request = buildInteractiveImportRequest(domain, row, transferMode, downloadId);
      if (!request) continue;
      updateRow(row.key, { status: 'previewing', statusMessage: 'Creating preview…' });
      const preview = await previewManualImport(request);
      if (!alive) {
        importing = false;
        return;
      }
      if (!preview.ok) {
        updateRow(row.key, { status: 'failed', statusMessage: preview.error });
        failedMessages.push(`${row.file.name}: ${preview.error}`);
        continue;
      }
      operationIds.push(preview.data.id);
      previewedOps.push({
        operationId: preview.data.id,
        key: row.key,
        fileName: row.file.name,
        destination: request.destination,
      });
      updateRow(row.key, { operationId: preview.data.id, statusMessage: 'Preview ready' });
    }

    if (operationIds.length) {
      const batchRecord: PendingInteractiveBatch = {
        domain,
        folder: activeFolder,
        downloadId,
        operations: previewedOps,
        recordedAt: new Date().toISOString(),
      };
      // Refuse to authorize if pending operation IDs cannot be durably persisted for recovery.
      if (!setPendingBatch(batchRecord)) {
        for (const op of previewedOps) {
          updateRow(op.key, { status: 'failed', statusMessage: 'Could not persist recovery IDs; not queued.' });
        }
        failedMessages.push('Browser storage could not save recovery operation IDs before queueing; free storage or enable localStorage and retry. Nothing in this batch was queued.');
      } else {
        const queued = await createManualImportCommands({ operation_ids: operationIds, priority });
        if (queued.ok) {
          setPendingBatch(null);
          if (!alive) return;
          for (const op of previewedOps) {
            updateRow(op.key, { status: 'queued', selected: false, statusMessage: 'Queued for import' });
          }
          notice = `Queued ${operationIds.length} ${operationIds.length === 1 ? 'file' : 'files'} for import.`;
          oncomplete({ domain, count: operationIds.length, operationIds });
        } else if (isDefiniteAdmissionRejection(queued.status)) {
          setPendingBatch(null);
          if (!alive) return;
          for (const op of previewedOps) {
            updateRow(op.key, { status: 'failed', statusMessage: queued.error });
          }
          failedMessages.push(`${queued.error} Nothing in this batch was queued.`);
        } else {
          // Unknown/uncertain outcome: retain pendingBatch and block duplicate authorizations until reconciled.
          if (!alive) return;
          for (const op of previewedOps) {
            updateRow(op.key, {
              status: 'uncertain',
              selected: false,
              statusMessage: 'Admission outcome unknown. Reconcile before re-authorizing.',
            });
          }
          failedMessages.push(`${queued.error} Admission outcome is unknown; operation IDs are retained. Reconcile queued imports before another authorization.`);
        }
      }
    }

    if (failedMessages.length) {
      error = failedMessages.join(' · ');
    }
    importing = false;
  }

  onMount(() => {
    alive = true;
    folders = loadSavedFolders();
    const retained = loadPendingBatch();
    if (retained) {
      pendingBatch = retained;
      unresolvedWrites.record({
        key: 'interactive-import-batch',
        requestId: retained.operations[0].operationId,
        kind: 'import',
        summary: `Interactive import batch admission outcome unknown (${retained.operations.length} file${retained.operations.length === 1 ? '' : 's'}).`,
        routeHash: currentRouteHash(),
        onReconcile: () => {
          if (alive) void reconcilePending();
        },
      });
    }
    dialog.showModal();
    if (initialFolder.trim()) {
      void openFolder(initialFolder);
    }
    return () => {
      alive = false;
      ++loadEpoch;
    };
  });
</script>

<dialog bind:this={dialog} class="interactive-import-dialog" aria-labelledby="interactive-import-title" {onclose}>
  <header class="modal-header">
    <div>
      <h2 id="interactive-import-title">{title || tr('Interactive Import')}</h2>
      {#if initialOwner}
        <p class="muted">{tr('Context:')} {initialOwner.title} ({initialOwner.domain === 'tv' ? tr('TV') : tr('Movies')})</p>
      {/if}
    </div>
    <button type="button" onclick={() => dialog.close()}>{tr('Close')}</button>
  </header>

  {#if pendingBatch}
    <div class="pending-banner" role="alert">
      <p>
        {tr('Previous interactive import admission outcome is unknown')} ({pendingBatch.operations.length} {pendingBatch.operations.length === 1 ? tr('operation') : tr('operations')} in <code>{pendingBatch.folder}</code>).
        {tr('Reconcile before authorizing another import.')}
      </p>
      <button type="button" disabled={reconciling || importing} onclick={() => void reconcilePending()}>
        {reconciling ? tr('Reconciling queued imports…') : tr('Reconcile queued imports')}
      </button>
    </div>
  {/if}

  {#if step === 'folder'}
    <InteractiveImportFolderView
      {domain}
      allowDomainSwitch={canSwitchDomain}
      bind:folderPath
      {folders}
      {loading}
      {error}
      onDomainChange={next => { if (canSwitchDomain) { domain = next; error = ''; } }}
      onOpenFolder={path => void openFolder(path)}
      onToggleFavorite={handleToggleFavorite}
      onRemoveRecent={handleRemoveRecent}
    />
  {:else}
    <div class="files-stage">
      <div class="toolbar">
        <div class="folder-banner">
          <strong>{activeFolder}</strong>
          <button type="button" disabled={loading || importing} aria-pressed={currentFavorite} onclick={() => handleToggleFavorite(activeFolder)}>
            {currentFavorite ? tr('Remove favorite') : tr('Favorite folder')}
          </button>
          <button type="button" disabled={loading || importing} onclick={() => { step = 'folder'; error = ''; notice = ''; }}>
            {tr('Change folder')}
          </button>
          <button type="button" disabled={loading || importing} onclick={() => void openFolder(activeFolder)}>
            {tr('Reload folder')}
          </button>
        </div>
        <div class="toolbar-inputs">
          <label class="filter-box">
            {tr('Filter files')}
            <input type="search" bind:value={filterTerm} placeholder={tr('Filename, title or group')} />
          </label>
          {#if libraryTotal > libraryItems.length}
            <div class="owner-search">
              <label>
                {tr('Find library title')}
                <input type="search" bind:value={ownerSearch} placeholder={domain === 'tv' ? tr('Search series') : tr('Search movies')} />
              </label>
              <button type="button" disabled={ownerSearchBusy || !ownerSearch.trim()} onclick={() => void searchLibraryTitles()}>
                {ownerSearchBusy ? tr('Searching…') : tr('Load title')}
              </button>
            </div>
          {/if}
        </div>
      </div>

      {#if loading}<p role="status">{tr('Scanning folder and matching files…')}</p>{/if}
      {#if notice}<p role="status">{notice}</p>{/if}
      {#if error}<p role="alert" class="error">{error}</p>{/if}
      {#if overBatchCap}
        <div class="pending-banner" role="alert">
          <p>{tr('Select at most')} {MAX_INTERACTIVE_IMPORT_BATCH} {tr('files per import batch')} ({selectedRows.length} {tr('selected')}).</p>
          <button type="button" disabled={importing} onclick={selectFirstBatchCap}>{tr('Select first 100')}</button>
        </div>
      {/if}

      {#if rows.length}
        <!-- svelte-ignore a11y_no_noninteractive_tabindex (Wide batch table needs keyboard horizontal scrolling.) -->
        <div class="table-wrap" role="region" aria-label={tr('Interactive import files')} tabindex="0">
          <table aria-label={tr('Interactive import files')}>
            <thead>
              <tr>
                <th scope="col">
                  <label class="select-head">
                    <input
                      type="checkbox"
                      aria-label={tr('Select all files')}
                      checked={allVisibleSelected}
                      disabled={importing || !visibleRows.length}
                      onchange={e => toggleAllVisible(e.currentTarget.checked)}
                    />
                  </label>
                </th>
                <th scope="col">{tr('File')}</th>
                <th scope="col">{domain === 'tv' ? tr('Series') : tr('Movie')}</th>
                {#if domain === 'tv'}
                  <th scope="col">{tr('Season')}</th>
                  <th scope="col">{tr('Episode(s)')}</th>
                {/if}
                <th scope="col">{tr('Quality')}</th>
                <th scope="col">{tr('Language')}</th>
                <th scope="col">{tr('Release group')}</th>
                <th scope="col">{tr('Indexer flags')}</th>
                {#if domain === 'tv'}
                  <th scope="col">{tr('Release type')}</th>
                {/if}
                <th scope="col">{tr('Status')}</th>
              </tr>
            </thead>
            <tbody>
              {#each visibleRows as row (row.key)}
                <InteractiveImportRowEditors
                  {domain}
                  {row}
                  {libraryItems}
                  seasons={row.ownerId !== null ? (seriesSeasons[row.ownerId] ?? []) : []}
                  episodes={row.ownerId !== null && row.season !== null ? (seriesEpisodes[`${row.ownerId}:${row.season}`] ?? []) : []}
                  {catalogs}
                  disabled={importing}
                  onToggleSelect={checked => updateRow(row.key, { selected: checked })}
                  onPickOwner={ownerId => void pickOwner(row.key, ownerId)}
                  onPickSeason={season => void pickSeason(row.key, row.ownerId, season)}
                  onUpdate={patch => updateRow(row.key, patch)}
                />
              {/each}
            </tbody>
          </table>
        </div>

        <footer class="modal-footer">
          <label>
            {tr('Import mode')}
            <select bind:value={transferMode} disabled={importing}>
              <option value="copy">{tr('Copy (keep source)')}</option>
              <option value="move">{tr('Move (retire source after import)')}</option>
              <option value="hardlink">{tr('Hardlink (same filesystem)')}</option>
            </select>
          </label>
          <label>
            {tr('Import priority')}
            <select bind:value={priority} disabled={importing}>
              <option value="normal">{tr('Normal')}</option>
              <option value="high">{tr('High')}</option>
            </select>
          </label>
          <button
            type="button"
            class="primary"
            disabled={importing || reconciling || pendingBatch !== null || !selectedRows.length || overBatchCap}
            onclick={() => void submitBatch()}
          >
            {importing
              ? tr('Importing selected files…')
              : `${tr('Import')} ${selectedRows.length} ${selectedRows.length === 1 ? tr('selected file') : tr('selected files')}`}
          </button>
        </footer>
      {:else if !loading}
        <p>{tr('No media files were found in this folder.')}</p>
      {/if}
    </div>
  {/if}
</dialog>

<style>
  .interactive-import-dialog {
    width: min(82rem, 96vw);
    max-height: 90vh;
    border: 1px solid var(--line, #cbd5de);
    border-radius: .5rem;
    padding: 1.25rem;
    color: var(--ink, inherit);
    background: var(--panel, #fff);
    overflow: auto;
  }
  .interactive-import-dialog::backdrop { background: #10233588; }
  .modal-header { display: flex; justify-content: space-between; align-items: start; gap: 1rem; border-bottom: 1px solid var(--line, #dce3e9); padding-bottom: .75rem; margin-bottom: 1rem; }
  .modal-header h2 { margin: 0; font-size: 1.25rem; }
  .modal-header p { margin: .25rem 0 0; font-size: .9rem; }
  .files-stage { display: grid; gap: .85rem; }
  .toolbar { display: flex; flex-wrap: wrap; justify-content: space-between; gap: .75rem; align-items: end; }
  .toolbar-inputs { display: flex; flex-wrap: wrap; gap: .6rem; align-items: end; }
  .owner-search { display: flex; flex-wrap: wrap; gap: .4rem; align-items: end; }
  .pending-banner { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: .5rem; padding: .6rem .75rem; border: 1px solid #c79a44; border-radius: .35rem; background: #fef4e2; color: #7a4b00; margin-bottom: .75rem; }
  .pending-banner p { margin: 0; font-size: .9rem; }
  .folder-banner { display: flex; flex-wrap: wrap; gap: .5rem; align-items: center; }
  .filter-box { min-width: 14rem; }
  .table-wrap { overflow-x: auto; max-width: 100%; border: 1px solid var(--line, #dce3e9); border-radius: .35rem; }
  table { width: 100%; border-collapse: collapse; min-width: 58rem; text-align: left; }
  th { padding: .5rem .4rem; border-bottom: 2px solid var(--line, #cbd5de); background: var(--panel, #f3f6f8); font-size: .85rem; white-space: nowrap; }
  .select-head { display: grid; place-items: center; min-width: 2rem; min-height: 2rem; }
  .modal-footer { display: flex; flex-wrap: wrap; gap: .75rem; align-items: end; justify-content: flex-end; border-top: 1px solid var(--line, #dce3e9); padding-top: .85rem; }
  .modal-footer label { min-width: 12rem; }
</style>
