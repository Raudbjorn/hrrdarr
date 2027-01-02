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
  } from './api';
  import type {
    CommandPriority,
    Episode,
    LibraryItem,
    MediaDomain,
    Mode,
  } from './api.generated';
  import { fileMetadataCatalogs, type FileMetadataCatalogs } from './file-metadata-draft';
  import {
    addRecentFolder,
    buildInteractiveImportRequest,
    deleteRecentFolder,
    extractReleaseGroup,
    loadSavedFolders,
    normalizeFolderPath,
    persistSavedFolders,
    resolveLanguageIds,
    resolveQualityId,
    rowValidationErrors,
    toggleFavorite,
    type InteractiveImportOwnerContext,
    type InteractiveImportRow,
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
  let error = $state('');
  let notice = $state('');
  let filterTerm = $state('');
  let transferMode = $state<Mode>('copy');
  let priority = $state<CommandPriority>('normal');

  let catalogs = $state.raw<FileMetadataCatalogs | null>(null);
  let libraryItems = $state.raw<LibraryItem[]>([]);
  let seriesSeasons = $state<Record<number, number[]>>({});
  let seriesEpisodes = $state<Record<string, Episode[]>>({});
  let rows = $state<InteractiveImportRow[]>([]);

  let alive = true;
  let loadEpoch = 0;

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
  const selectedRows = $derived(rows.filter(r => r.selected && r.status !== 'queued' && r.status !== 'imported'));
  const allVisibleSelected = $derived(
    visibleRows.length > 0 && visibleRows.every(r => r.selected || r.status === 'queued' || r.status === 'imported'),
  );
  const currentFavorite = $derived(!!activeFolder && folders.favorites.includes(activeFolder));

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
    const [definitions, schema, lib] = await Promise.all([
      listQualityDefinitions(scope),
      getCustomFormatSchema(scope),
      listLibrary(scope, 0, { limit: 200 }),
    ]);
    if (!alive) return null;
    if (lib.ok) {
      libraryItems = lib.data.items;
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
            ownerId = data.movie.id;
            ownerTitle = data.movie.year ? `${data.movie.title} (${data.movie.year})` : data.movie.title;
            const libEntry = libById.get(data.movie.id);
            ownerPath = libEntry?.path ?? ownerPath;
            matchNote = `Matched ${ownerTitle}`;
          } else if (scope === 'tv' && 'series' in data && data.series) {
            ownerId = data.series.id;
            ownerTitle = data.series.title;
            const libEntry = libById.get(data.series.id);
            ownerPath = libEntry?.path ?? ownerPath;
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
          }
        }

        const qualityId = cat ? resolveQualityId(parsedQualityName, cat.qualities) : null;
        const languageIds = cat ? resolveLanguageIds(parsedLanguages, cat.languages) : [];
        const releaseGroup = extractReleaseGroup(file.name);

        const row: InteractiveImportRow = {
          key: file.path,
          file,
          selected: ownerId !== null && (scope === 'movies' || episodeIds.length > 0),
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
          status: 'ready',
          operationId: null,
          statusMessage: '',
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
    if (ownerId === null) {
      updateRow(key, { ownerId: null, ownerTitle: '', ownerPath: '', season: null, episodeIds: [] });
      return;
    }
    const existing = libraryItems.find(item => item.id === ownerId);
    let ownerTitle = existing?.title ?? '';
    let ownerPath = existing?.path ?? '';
    if (!ownerPath) {
      const detail = await getLibrary(domain, ownerId);
      if (!alive) return;
      if (detail.ok) {
        ownerTitle = detail.data.title;
        ownerPath = detail.data.path;
      }
    }
    updateRow(key, { ownerId, ownerTitle, ownerPath, season: null, episodeIds: [] });
    if (domain === 'tv') {
      const seasons = await loadSeriesSeasons(ownerId);
      if (!alive) return;
      if (seasons.length === 1) {
        await pickSeason(key, ownerId, seasons[0]);
      }
    }
  }

  async function pickSeason(key: string, ownerId: number | null, season: number | null) {
    updateRow(key, { season, episodeIds: [] });
    if (ownerId !== null && season !== null) {
      await loadSeasonEpisodesCached(ownerId, season);
    }
  }

  function toggleAllVisible(checked: boolean) {
    const keys = new Set(visibleRows.map(r => r.key));
    rows = rows.map(r =>
      keys.has(r.key) && r.status !== 'queued' && r.status !== 'imported'
        ? { ...r, selected: checked }
        : r,
    );
  }

  async function submitBatch() {
    if (importing || !selectedRows.length) return;
    error = '';
    notice = '';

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
    const previewedKeys: string[] = [];
    const failedMessages: string[] = [];

    for (const row of selectedRows) {
      const request = buildInteractiveImportRequest(domain, row, transferMode, downloadId);
      if (!request) continue;
      updateRow(row.key, { status: 'previewing', statusMessage: 'Creating preview…' });
      const preview = await previewManualImport(request);
      if (!alive) return;
      if (!preview.ok) {
        updateRow(row.key, { status: 'failed', statusMessage: preview.error });
        failedMessages.push(`${row.file.name}: ${preview.error}`);
        continue;
      }
      operationIds.push(preview.data.id);
      previewedKeys.push(row.key);
      updateRow(row.key, { operationId: preview.data.id, statusMessage: 'Preview ready' });
    }

    if (operationIds.length) {
      const queued = await createManualImportCommands({ operation_ids: operationIds, priority });
      if (!alive) return;
      if (queued.ok) {
        for (const key of previewedKeys) {
          updateRow(key, { status: 'queued', selected: false, statusMessage: 'Queued for import' });
        }
        notice = `Queued ${operationIds.length} ${operationIds.length === 1 ? 'file' : 'files'} for import.`;
        oncomplete({ domain, count: operationIds.length, operationIds });
      } else {
        for (const key of previewedKeys) {
          updateRow(key, { status: 'failed', statusMessage: queued.error });
        }
        failedMessages.push(queued.error);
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

  {#if step === 'folder'}
    <InteractiveImportFolderView
      {domain}
      {allowDomainSwitch}
      bind:folderPath
      {folders}
      {loading}
      {error}
      onDomainChange={next => { domain = next; error = ''; }}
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
        <label class="filter-box">
          {tr('Filter files')}
          <input type="search" bind:value={filterTerm} placeholder={tr('Filename, title or group')} />
        </label>
      </div>

      {#if loading}<p role="status">{tr('Scanning folder and matching files…')}</p>{/if}
      {#if notice}<p role="status">{notice}</p>{/if}
      {#if error}<p role="alert" class="error">{error}</p>{/if}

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
            disabled={importing || !selectedRows.length}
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
  .folder-banner { display: flex; flex-wrap: wrap; gap: .5rem; align-items: center; }
  .filter-box { min-width: 14rem; }
  .table-wrap { overflow-x: auto; max-width: 100%; border: 1px solid var(--line, #dce3e9); border-radius: .35rem; }
  table { width: 100%; border-collapse: collapse; min-width: 58rem; text-align: left; }
  th { padding: .5rem .4rem; border-bottom: 2px solid var(--line, #cbd5de); background: var(--panel, #f3f6f8); font-size: .85rem; white-space: nowrap; }
  .select-head { display: grid; place-items: center; min-width: 2rem; min-height: 2rem; }
  .modal-footer { display: flex; flex-wrap: wrap; gap: .75rem; align-items: end; justify-content: flex-end; border-top: 1px solid var(--line, #dce3e9); padding-top: .85rem; }
  .modal-footer label { min-width: 12rem; }
</style>
