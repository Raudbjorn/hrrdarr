<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { useTranslation } from './i18n';
  import { formatBytes } from './backup-view';
  import { formatInstant, formatSeconds } from './instant';
  import { confirmation as confirming } from './confirmation';
  import { libraryHash } from './routes';
  import ActivityIcon from '../features/activity/ActivityIcon.svelte';
  import BlocklistDetailsModal from '../features/activity/BlocklistDetailsModal.svelte';
  import BlocklistOptionsModal from '../features/activity/BlocklistOptionsModal.svelte';
  import BlocklistFilterModal from '../features/activity/BlocklistFilterModal.svelte';
  import {
    BLOCKLIST_SORT_OPTIONS,
    blocklistOriginLabel,
    describeBlocklistQuality,
    loadBlocklistCustomFilters,
    loadBlocklistTableOptions,
    matchesBlocklistEntry,
    saveBlocklistCustomFilters,
    saveBlocklistTableOptions,
    type BlocklistCustomFilter,
    type BlocklistFilterPreset,
    type BlocklistTableOptions,
  } from './blocklist-options';
  import type {
    ApiPage,
    BlocklistClearCommand,
    BlocklistEntry,
    BlocklistIdentity,
    BlocklistQuery,
    BlocklistSort,
    BlocklistSortDirection,
    MediaDomain,
  } from './api.generated';
  import {
    blocklistKey,
    cancelBlocklistClearCommand,
    createBlocklistClearCommand,
    deleteBlocklistClearCommand,
    deleteBlocklistEntries,
    deleteBlocklistEntry,
    getBlocklistClearCommand,
    listBlocklist,
    listBlocklistClearCommands,
    listLibrary,
  } from './api';

  const tr = useTranslation();

  let tableOptions = $state<BlocklistTableOptions>(untrack(() => loadBlocklistTableOptions()));
  let customFilters = $state<BlocklistCustomFilter[]>(untrack(() => loadBlocklistCustomFilters()));
  let filterPreset = $state<BlocklistFilterPreset>('all');
  let customFilterId = $state('');
  let searchText = $state('');
  let appliedSearch = $state('');

  let page = $state<ApiPage<BlocklistEntry> | null>(null);
  let detailModal = $state<{ entry: BlocklistEntry; opener: HTMLButtonElement | null } | null>(null);
  let optionsOpen = $state(false);
  let filterOpen = $state(false);
  let optionsOpener = $state<HTMLButtonElement | null>(null);
  let filterOpener = $state<HTMLButtonElement | null>(null);

  let media = $state('');
  let libraryIds = $state<string[]>([]);
  let protocol = $state('');
  let sort = $state<BlocklistSort>('date');
  let direction = $state<BlocklistSortDirection>('desc');
  let titles = $state<{ id: number; label: string }[]>([]);
  let totalTitles = $state(0);
  let loadingTitles = $state(false);
  let titleError = $state('');

  let query = $state<BlocklistQuery>({ limit: untrack(() => tableOptions.pageSize), offset: 0 });
  let selected = $state<BlocklistIdentity[]>([]);
  let confirmation = $state<{ ids: BlocklistIdentity[]; single: boolean; opener?: HTMLButtonElement | null } | null>(null);
  let busy = $state(false);
  let ready = $state(false);
  let uncertain = $state(false);
  let error = $state('');
  let notice = $state('');

  let clearDomain = $state('');
  let pendingClear = $state<MediaDomain | null>(null);
  let clearPage = $state<ApiPage<BlocklistClearCommand> | null>(null);
  let clearCommand = $state<BlocklistClearCommand | null>(null);
  let clearOffset = $state(0);
  let clearBusy = $state(false);
  let clearReady = $state(false);
  let clearUncertain = $state(false);
  let clearError = $state('');
  let clearNotice = $state('');
  let deleteClearHistory = $state(false);
  let unknownClearDomain: MediaDomain | null = null;
  let alive = true;
  let clearTimer: ReturnType<typeof setTimeout> | undefined;

  const cols = $derived(tableOptions.columns);
  const activeCustomFilter = $derived(customFilters.find(f => f.id === customFilterId) ?? null);
  const activeCustomCount = $derived((filterPreset !== 'all' ? 1 : 0) + (activeCustomFilter ? 1 : 0));
  const pageFiltered = $derived(
    !!activeCustomFilter || filterPreset === 'failed_download' || filterPreset === 'source_snapshot'
    || ((filterPreset === 'torrent' || filterPreset === 'usenet') && !!protocol && protocol !== filterPreset),
  );
  const visibleItems = $derived.by(() => {
    const items = page?.items ?? [];
    return items.filter(entry => matchesBlocklistEntry(entry, appliedSearch, filterPreset, activeCustomFilter));
  });
  const allVisibleSelected = $derived(
    visibleItems.length > 0 && visibleItems.every(entry => checked(entry.id)),
  );
  const visibleColumnCount = $derived(
    3 + Object.values(cols).filter(Boolean).length,
  );

  async function loadTitles() {
    if (!media || loadingTitles) return;
    loadingTitles = true;
    titleError = '';
    const result = await listLibrary(media as MediaDomain, titles.length, { limit: 100 });
    loadingTitles = false;
    if (!result.ok) {
      titleError = result.error;
      return;
    }
    totalTitles = result.data.total;
    for (const { id, title, year } of result.data.items) {
      titles.push({ id, label: year ? `${title} (${year})` : title });
    }
  }

  function changeMedia(event: Event) {
    media = (event.currentTarget as HTMLSelectElement).value;
    libraryIds = [];
    titles = [];
    totalTitles = 0;
    titleError = '';
    void loadTitles();
  }

  const clearTerminal = (command: BlocklistClearCommand) => ['succeeded', 'failed', 'cancelled'].includes(command.status);
  const commandDate = (value: number | null) => (value === null ? 'Not recorded' : formatSeconds(value));
  function later() {
    clearTimeout(clearTimer);
    if (alive && !document.hidden) clearTimer = setTimeout(() => void readClearCommands(), 5000);
  }

  async function readClearCommands(explicit = false) {
    if (!alive || clearBusy || document.hidden) return;
    clearBusy = true;
    clearTimeout(clearTimer);
    const result = await listBlocklistClearCommands({
      limit: 25,
      offset: clearOffset,
      ...(unknownClearDomain ? { media_type: unknownClearDomain } : {}),
    });
    if (!alive) return;
    let success = result.ok;
    if (result.ok) {
      clearPage = result.data;
      if (explicit && unknownClearDomain) {
        clearCommand = result.data.items.find(command => command.target.media_type === unknownClearDomain) ?? null;
      } else if (!clearCommand) {
        clearCommand = result.data.items[0] ?? null;
      }
    } else {
      clearError = result.error;
      clearReady = false;
    }
    if (success && clearCommand && !document.hidden) {
      const detail = await getBlocklistClearCommand(clearCommand.id);
      if (!alive) return;
      if (detail.ok) clearCommand = detail.data;
      else if (detail.status === 404) {
        clearCommand = null;
        deleteClearHistory = false;
      } else {
        success = false;
        clearReady = false;
        clearError = detail.error;
      }
    }
    if (success) {
      clearReady = true;
      if (explicit) {
        clearUncertain = false;
        unknownClearDomain = null;
        clearError = '';
        clearNotice = 'Domain command history checked, including terminal results. A lost response cannot be uniquely matched to a request; inspect this history before deliberately requesting another clear.';
      }
    }
    clearBusy = false;
    later();
  }

  async function clearAction(action: 'create' | 'cancel' | 'delete') {
    if (clearBusy || !clearReady || clearUncertain || uncertain || (action === 'create' ? !pendingClear : !clearCommand)) {
      return;
    }
    const domain = action === 'create' ? pendingClear! : clearCommand!.target.media_type;
    clearBusy = true;
    clearTimeout(clearTimer);
    clearError = '';
    clearNotice = '';
    deleteClearHistory = false;
    const result =
      action === 'create'
        ? await createBlocklistClearCommand({ target: { media_type: domain }, priority: 'normal' })
        : action === 'cancel'
          ? await cancelBlocklistClearCommand(clearCommand!.id)
          : await deleteBlocklistClearCommand(clearCommand!.id);
    if (!alive) return;
    clearBusy = false;
    pendingClear = null;
    if (result.ok) {
      if (action === 'delete') clearCommand = null;
      else clearCommand = result.data as BlocklistClearCommand;
      clearNotice =
        action === 'create'
          ? `Whole ${domain === 'tv' ? 'TV' : 'Movies'} blocklist clear requested.`
          : action === 'cancel'
            ? 'Cancellation requested. Check whether cancellation or the atomic clear completed first.'
            : 'Terminal clear command history deleted; blocklist removals remain.';
    } else {
      clearError = `${result.error}${result.code ? ` (${result.code})` : ''}`;
      clearUncertain = !result.status || result.code === 'blocklist_clear_timeout';
      if (clearUncertain) {
        unknownClearDomain = domain;
        clearOffset = 0;
        clearError += ' The request may have committed. Check clear command status before another action. No automatic retry will occur.';
      }
    }
    await readClearCommands();
  }

  const key = blocklistKey;
  const languages = (entry: BlocklistEntry) => entry.language_names.join(', ') || 'Unknown';
  const formats = (entry: BlocklistEntry) => (entry.custom_formats === null ? 'Unavailable' : entry.custom_formats.join(', ') || 'None');
  const titleOf = (id: BlocklistIdentity) => page?.items.find(entry => key(entry.id) === key(id))?.source_title ?? 'Blocklist entry';
  const checked = (id: BlocklistIdentity) => selected.some(item => key(item) === key(id));
  const date = (value: string | null) => (value === null ? 'Unknown' : formatInstant(value));
  const protocolKind = (entry: BlocklistEntry) => (entry.protocol === 'torrent' ? 'torrent' : entry.protocol === 'usenet' ? 'usenet' : 'unknown');

  function toggle(id: BlocklistIdentity) {
    selected = checked(id) ? selected.filter(item => key(item) !== key(id)) : [...selected, id];
  }

  function toggleSelectAll(next: boolean) {
    if (next) {
      const existing = new Set(selected.map(key));
      const additions = visibleItems.map(e => e.id).filter(id => !existing.has(key(id)));
      selected = [...selected, ...additions];
    } else {
      const drop = new Set(visibleItems.map(e => key(e.id)));
      selected = selected.filter(id => !drop.has(key(id)));
    }
  }

  function buildQuery(offset = 0): BlocklistQuery {
    const ids = libraryIds.join(',');
    const effectiveProtocol =
      protocol || (filterPreset === 'torrent' || filterPreset === 'usenet' ? filterPreset : '');
    return {
      limit: tableOptions.pageSize,
      offset,
      ...(media ? { media_type: media as MediaDomain } : {}),
      ...(ids ? (media === 'tv' ? { series_ids: ids } : { movie_ids: ids }) : {}),
      ...(effectiveProtocol ? { protocols: effectiveProtocol } : {}),
      ...(appliedSearch ? { q: appliedSearch } : {}),
      sort,
      sort_direction: direction,
    };
  }

  async function load(reconcile = false) {
    if (busy || !alive) return;
    busy = true;
    confirmation = null;
    selected = [];
    detailModal = null;
    const result = await listBlocklist(query);
    if (!alive) return;
    busy = false;
    if (result.ok) {
      page = result.data;
      ready = true;
      if (reconcile) {
        uncertain = false;
        error = '';
        notice = 'Blocklist readback complete. Inspect the current entries before another removal.';
      }
    } else {
      ready = false;
      error = result.error;
    }
  }

  async function apply() {
    if (busy || uncertain) return;
    if (libraryIds.length > 100) {
      error = 'Select up to 100 titles.';
      return;
    }
    appliedSearch = searchText.trim();
    query = buildQuery(0);
    error = '';
    notice = '';
    await load();
  }

  function toggleSort(nextSort: BlocklistSort) {
    if (busy || uncertain || !!confirmation) return;
    if (sort === nextSort) direction = direction === 'desc' ? 'asc' : 'desc';
    else {
      sort = nextSort;
      direction = nextSort === 'date' || nextSort === 'published_at' || nextSort === 'size_bytes' ? 'desc' : 'asc';
    }
    query = buildQuery(0);
    void load();
  }

  function ariaSortFor(column: BlocklistSort): 'ascending' | 'descending' | 'none' {
    if (sort !== column) return 'none';
    return direction === 'asc' ? 'ascending' : 'descending';
  }

  function resetFilters() {
    media = '';
    libraryIds = [];
    titles = [];
    totalTitles = 0;
    protocol = '';
    searchText = '';
    appliedSearch = '';
    filterPreset = 'all';
    customFilterId = '';
    sort = 'date';
    direction = 'desc';
    query = buildQuery(0);
    error = '';
    notice = '';
    void load();
  }

  async function remove() {
    if (!confirmation || busy || uncertain || !ready) return;
    const request = confirmation;
    busy = true;
    error = '';
    notice = '';
    const result = request.single
      ? await deleteBlocklistEntry(request.ids[0])
      : await deleteBlocklistEntries({ ids: request.ids });
    if (!alive) return;
    busy = false;
    confirmation = null;
    if (result.ok) {
      notice = 'Blocklist entries removed. Library records, files and client downloads remain intact.';
      await load();
    } else {
      error = `${result.error}${result.code ? ` (${result.code})` : ''}`;
      uncertain = !result.status;
      if (uncertain) {
        error += ' The response was lost or unreadable; removal may have completed. Refresh blocklist to read back saved state. No automatic removal retry will occur.';
      }
    }
  }

  $effect(() => {
    const trimmed = searchText.trim();
    if (trimmed === appliedSearch || busy || uncertain || confirmation) return;
    const timer = setTimeout(() => {
      if (!busy && !uncertain && !confirmation) void apply();
    }, 250);
    return () => clearTimeout(timer);
  });

  onMount(() => {
    alive = true;
    void load();
    void readClearCommands();
    const visibility = () => {
      clearTimeout(clearTimer);
      if (!document.hidden) void readClearCommands();
    };
    document.addEventListener('visibilitychange', visibility);
    return () => {
      alive = false;
      clearTimeout(clearTimer);
      document.removeEventListener('visibilitychange', visibility);
    };
  });
</script>

{#snippet target(entry: BlocklistEntry)}
  {@const id = entry.target.media_type === 'tv' ? entry.target.series_id : entry.target.movie_id}
  <a href={libraryHash(entry.target.media_type, id)}>{entry.library_title}</a>
  {#each entry.episode_titles as epTitle, idx (idx)}<small>{epTitle || tr('Untitled episode')}</small>{/each}
{/snippet}

<section aria-labelledby="blocklist-heading">
  <div class="heading">
    <div>
      <h1 id="blocklist-heading">{tr('Blocklist')}</h1>
      <p>{tr('Searches and RSS skip these releases. Entries come from downloads that failed here and from imported Sonarr and Radarr snapshots. Remove an entry to allow its release again.')}</p>
    </div>
    <div class="header-actions">
      <button
        type="button"
        bind:this={filterOpener}
        aria-haspopup="dialog"
        disabled={busy || uncertain || !!confirmation}
        onclick={() => { filterOpen = true; }}
      >
        <ActivityIcon name="filter" size={14} />
        <span>{tr('Custom filters')}{activeCustomCount ? ` (${activeCustomCount})` : ''}</span>
      </button>
      <button
        type="button"
        bind:this={optionsOpener}
        aria-haspopup="dialog"
        disabled={busy || !!confirmation}
        onclick={() => { optionsOpen = true; }}
      >
        <ActivityIcon name="sliders" size={14} />
        <span>{tr('Table options')}</span>
      </button>
      <button type="button" disabled={busy} onclick={() => load(true)}>{tr('Refresh blocklist')}</button>
    </div>
  </div>

  {#if busy}<p role="status">{tr('Reading or updating blocklist…')}</p>{/if}
  {#if error}<p role="alert" class="error">{tr(error)}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}

  <form class="filters" onsubmit={event => { event.preventDefault(); void apply(); }}>
    <fieldset disabled={uncertain || !!confirmation}>
      <legend>{tr('Blocklist filters')}</legend>
      <label>
        {tr('Search blocklist')}
        <input
          type="search"
          maxlength="120"
          bind:value={searchText}
          placeholder={tr('Release title, series, movie, indexer…')}
        />
      </label>
      <label>
        {tr('Blocklist media')}
        <select value={media} disabled={busy || loadingTitles} onchange={changeMedia}>
          <option value="">{tr('All media')}</option>
          <option value="tv">{tr('TV')}</option>
          <option value="movies">{tr('Movies')}</option>
        </select>
      </label>
      {#if media}
        <label>
          {tr('Library titles')}
          <select multiple disabled={busy} bind:value={libraryIds}>
            {#each titles as item (item.id)}<option value={String(item.id)}>{item.label}</option>{/each}
          </select>
        </label>
        {#if loadingTitles}<span role="status">{tr('Loading titles…')}</span>
        {:else if titleError}<span role="alert">{titleError}</span><button type="button" disabled={busy} onclick={loadTitles}>{tr('Retry titles')}</button>
        {:else if titles.length < totalTitles}<button type="button" disabled={busy} onclick={loadTitles}>{tr('Load more titles')}</button>{/if}
        {#if libraryIds.length}<button type="button" disabled={busy} onclick={() => (libraryIds = [])}>{tr('All titles')}</button>{/if}
      {/if}
      <label>
        {tr('Blocklist protocol')}
        <select disabled={busy} bind:value={protocol}>
          <option value="">{tr('All protocols, including absent')}</option>
          <option value="torrent">{tr('Torrent')}</option>
          <option value="usenet">{tr('Usenet')}</option>
          <option value="unknown">{tr('Explicitly unknown')}</option>
        </select>
      </label>
      <label>
        {tr('Sort blocklist by')}
        <select disabled={busy} bind:value={sort}>
          {#each BLOCKLIST_SORT_OPTIONS as opt (opt.value)}
            <option value={opt.value}>{tr(opt.label)}</option>
          {/each}
        </select>
      </label>
      <label>
        {tr('Blocklist sort direction')}
        <select disabled={busy} bind:value={direction}>
          <option value="desc">{tr('Descending')}</option>
          <option value="asc">{tr('Ascending')}</option>
        </select>
      </label>
      <button type="submit" disabled={busy}>{tr('Apply blocklist filters')}</button>
      <button type="button" disabled={busy} onclick={resetFilters}>{tr('Clear filters')}</button>
    </fieldset>
  </form>

  {#if activeCustomCount > 0 || appliedSearch}
    <div class="active-chips" role="status" aria-label={tr('Active blocklist filters')}>
      {#if appliedSearch}<span class="chip">{tr('Search:')} "{appliedSearch}"</span>{/if}
      {#if filterPreset !== 'all'}<span class="chip">{tr('Preset:')} {filterPreset}</span>{/if}
      {#if activeCustomFilter}<span class="chip">{tr('Custom filter:')} {activeCustomFilter.name}</span>{/if}
    </div>
  {/if}

  <div class="surface">
    {#if page}
      <div class="table-toolbar">
        <p>
          {#if pageFiltered}
            {page.total} {tr('entries before page filters.')}
            {visibleItems.length} {tr('of')} {page.items.length} {tr('shown on this page.')}
          {:else}
            {page.total} {tr('matching entries.')}
          {/if}
          {tr('Selection applies only to the current page.')}
        </p>
        <button
          type="button"
          class="danger"
          disabled={busy || uncertain || !ready || selected.length === 0}
          onclick={() => { confirmation = { ids: [...selected], single: false }; }}
        >
          {tr('Remove selected entries (')}{selected.length})
        </button>
      </div>

      <!-- svelte-ignore a11y_no_noninteractive_tabindex (Wide blocklist table needs keyboard horizontal scrolling.) -->
      <div class="scroll" role="region" aria-label={tr('Blocklist table')} tabindex="0">
        <table aria-label={tr('Blocklist entries')}>
          <thead>
            <tr>
              <th scope="col">
                <input
                  type="checkbox"
                  aria-label={tr('Select all visible blocklist entries')}
                  checked={allVisibleSelected}
                  disabled={busy || uncertain || !!confirmation || !visibleItems.length}
                  onchange={e => toggleSelectAll(e.currentTarget.checked)}
                />
              </th>
              <th scope="col" aria-sort={ariaSortFor('source_title')}>
                <button type="button" class="sort-btn" onclick={() => toggleSort('source_title')}>{tr('Source title')}</button>
              </th>
              {#if cols.library}<th scope="col">{tr('Library target')}</th>{/if}
              {#if cols.quality}
                <th scope="col" aria-sort={ariaSortFor('quality')}>
                  <button type="button" class="sort-btn" onclick={() => toggleSort('quality')}>{tr('Quality')}</button>
                </th>
              {/if}
              {#if cols.languages}
                <th scope="col" aria-sort={ariaSortFor('languages')}>
                  <button type="button" class="sort-btn" onclick={() => toggleSort('languages')}>{tr('Languages')}</button>
                </th>
              {/if}
              {#if cols.customFormats}<th scope="col">{tr('Custom formats')}</th>{/if}
              {#if cols.date}
                <th scope="col" aria-sort={ariaSortFor('date')}>
                  <button type="button" class="sort-btn" onclick={() => toggleSort('date')}>{tr('Date')}</button>
                </th>
              {/if}
              {#if cols.published}
                <th scope="col" aria-sort={ariaSortFor('published_at')}>
                  <button type="button" class="sort-btn" onclick={() => toggleSort('published_at')}>{tr('Published')}</button>
                </th>
              {/if}
              {#if cols.size}
                <th scope="col" aria-sort={ariaSortFor('size_bytes')}>
                  <button type="button" class="sort-btn" onclick={() => toggleSort('size_bytes')}>{tr('Size')}</button>
                </th>
              {/if}
              {#if cols.protocol}<th scope="col">{tr('Protocol')}</th>{/if}
              {#if cols.indexer}<th scope="col">{tr('Indexer')}</th>{/if}
              {#if cols.reason}<th scope="col">{tr('Reason')}</th>{/if}
              <th scope="col">{tr('Actions')}</th>
            </tr>
          </thead>
          <tbody>
            {#each visibleItems as entry (key(entry.id))}
              {@const pKind = protocolKind(entry)}
              <tr>
                <td>
                  <input
                    type="checkbox"
                    aria-label={`Select ${entry.target.media_type} ${entry.source_title}${'source_id' in entry.id ? ` (${entry.id.source_id})` : ''}`}
                    checked={checked(entry.id)}
                    disabled={busy || uncertain || !!confirmation}
                    onchange={() => toggle(entry.id)}
                  />
                </td>
                <td>
                  <button
                    type="button"
                    class="title-btn"
                    aria-haspopup="dialog"
                    disabled={busy || !!confirmation}
                    onclick={e => { detailModal = { entry, opener: e.currentTarget }; }}
                  >
                    {entry.source_title}
                  </button>
                </td>
                {#if cols.library}<td>{@render target(entry)}</td>{/if}
                {#if cols.quality}<td>{describeBlocklistQuality(entry.quality)}</td>{/if}
                {#if cols.languages}<td>{languages(entry)}</td>{/if}
                {#if cols.customFormats}<td>{formats(entry)}</td>{/if}
                {#if cols.date}<td>{date(entry.occurred_at)}</td>{/if}
                {#if cols.published}<td>{date(entry.published_at)}</td>{/if}
                {#if cols.size}<td>{entry.size_bytes !== null ? formatBytes(entry.size_bytes) : tr('Unknown')}</td>{/if}
                {#if cols.protocol}
                  <td>
                    <span class={`pill tone-${pKind === 'torrent' ? 'info' : pKind === 'usenet' ? 'success' : 'neutral'}`}>
                      <ActivityIcon name={pKind} size={14} />
                      <span>{entry.protocol ?? tr('Not supplied')}</span>
                    </span>
                  </td>
                {/if}
                {#if cols.indexer}<td>{entry.failure?.indexer ?? '—'}</td>{/if}
                {#if cols.reason}<td>{tr(blocklistOriginLabel(entry))}</td>{/if}
                <td>
                  <div class="row-actions">
                    <button
                      type="button"
                      class="icon-btn"
                      aria-haspopup="dialog"
                      aria-label={tr('Details for {0}', { 0: entry.source_title })}
                      disabled={busy || !!confirmation}
                      onclick={e => { detailModal = { entry, opener: e.currentTarget }; }}
                    >
                      <ActivityIcon name="info" size={14} />
                      <span>{tr('Details')}</span>
                    </button>
                    <button
                      type="button"
                      class="icon-btn danger"
                      aria-label={tr('Remove {0} from blocklist', { 0: entry.source_title })}
                      disabled={busy || uncertain || !ready || !!confirmation}
                      onclick={e => { confirmation = { ids: [entry.id], single: true, opener: e.currentTarget }; }}
                    >
                      <ActivityIcon name="trash" size={14} />
                      <span>{tr('Remove')}</span>
                    </button>
                  </div>
                </td>
              </tr>
            {:else}
              <tr><td colspan={visibleColumnCount}>{pageFiltered && page.total > page.items.length ? tr('No matching entries on this page.') : tr('No matching blocklist entries.')}</td></tr>
            {/each}
          </tbody>
        </table>
      </div>

      <div class="actions">
        <button
          type="button"
          disabled={busy || uncertain || !!confirmation || page.offset === 0}
          onclick={() => {
            query = { ...query, offset: Math.max(0, page!.offset - tableOptions.pageSize), limit: tableOptions.pageSize };
            void load();
          }}
        >
          {tr('Previous blocklist page')}
        </button>
        <button
          type="button"
          disabled={busy || uncertain || !!confirmation || page.offset + page.limit >= page.total}
          onclick={() => {
            query = { ...query, offset: page!.offset + page!.limit, limit: tableOptions.pageSize };
            void load();
          }}
        >
          {tr('Next blocklist page')}
        </button>
      </div>
    {/if}

    {#if confirmation}
      <section
        class="confirmation"
        aria-label={tr('Confirm blocklist removal')}
        {@attach confirming(() => { if (!busy) confirmation = null; }, confirmation.opener ?? undefined)}
      >
        <h2>{tr('Remove')} {confirmation.ids.length} blocklist {confirmation.ids.length === 1 ? 'entry' : 'entries'}?</h2>
        <p>{tr('Searches can take the selected releases again. Importing the same snapshot does not bring its entries back. Files, library titles and client downloads stay as they are.')}</p>
        <ul>
          {#each confirmation.ids as id (key(id))}
            <li>
              {titleOf(id)}
              {#if 'source_id' in id}<small>{id.application} {tr('source record')} {id.source_id}, {id.fingerprint}</small>{/if}
            </li>
          {/each}
        </ul>
        <div class="actions">
          <button type="button" class="danger" disabled={busy || uncertain} onclick={remove}>{tr('Confirm blocklist removal')}</button>
          <button type="button" disabled={busy} onclick={() => (confirmation = null)}>{tr('Keep blocklist entries')}</button>
        </div>
      </section>
    {/if}
  </div>

  <section class="surface clear-section" aria-label={tr('Clear whole blocklist domain')}>
    <h2>{tr('Clear an entire domain')}</h2>
    <p>{tr('This is separate from selected-entry removal. It clears every entry in the chosen media domain when the command executes, including entries added while it waits. Current list filters and selection are ignored. Files, library records and client downloads remain.')}</p>
    <label>
      {tr('Clear domain')}
      <select bind:value={clearDomain} disabled={clearBusy || clearUncertain || !!pendingClear}>
        <option value="">{tr('Choose a domain explicitly')}</option>
        <option value="tv">{tr('TV')}</option>
        <option value="movies">{tr('Movies')}</option>
      </select>
    </label>
    <div class="actions">
      <button type="button" disabled={clearBusy || !clearReady || clearUncertain || uncertain || !clearDomain} onclick={() => { pendingClear = clearDomain as MediaDomain; confirmation = null; }}>
        {tr('Clear entire domain')}
      </button>
      <button type="button" disabled={clearBusy} onclick={() => readClearCommands(true)}>{tr('Check clear command status')}</button>
    </div>
    {#if clearBusy}<p role="status">{tr('Reading or updating clear commands…')}</p>{/if}
    {#if clearError}<p role="alert" class="error">{clearError}</p>{/if}
    {#if clearNotice}<p role="status">{clearNotice}</p>{/if}
    {#if pendingClear}
      <section class="confirmation" aria-label={tr('Confirm whole-domain clear')} {@attach confirming(() => { if (!clearBusy) pendingClear = null; })}>
        <h3>{tr('Clear the entire')} {pendingClear === 'tv' ? tr('TV') : tr('Movies')} {tr('blocklist?')}</h3>
        <p>{tr('All entries present in')} {pendingClear === 'tv' ? tr('TV') : tr('Movies')} {tr('when this command executes will be removed, regardless of the current filters, page or selected entries. The other media domain is preserved. Searches can then take those releases again. Importing the same snapshots will not restore cleared entries.')}</p>
        <div class="actions">
          <button type="button" disabled={clearBusy || clearUncertain} onclick={() => clearAction('create')}>{tr('Confirm clear')} {pendingClear === 'tv' ? tr('TV') : tr('Movies')} blocklist</button>
          <button type="button" disabled={clearBusy} onclick={() => (pendingClear = null)}>{tr('Keep domain blocklist')}</button>
        </div>
      </section>
    {/if}
    {#if clearPage}
      <h3>{tr('Clear command history')}</h3>
      <p>{clearPage.total} {tr('clear commands')}</p>
      <ul>
        {#each clearPage.items as command (command.id)}
          <li>
            <button type="button" disabled={clearBusy} onclick={() => { clearCommand = command; deleteClearHistory = false; void readClearCommands(); }}>
              {command.target.media_type} {tr('clear:')} {command.status} ({command.id})
            </button>
          </li>
        {/each}
      </ul>
      <div class="actions">
        <button type="button" disabled={clearBusy || clearOffset === 0 || clearUncertain} onclick={() => { clearOffset = Math.max(0, clearOffset - 25); void readClearCommands(); }}>{tr('Previous clear commands')}</button>
        <button type="button" disabled={clearBusy || clearOffset + 25 >= clearPage.total || clearUncertain} onclick={() => { clearOffset += 25; void readClearCommands(); }}>{tr('Next clear commands')}</button>
      </div>
    {/if}
    {#if clearCommand}
      <section aria-label={tr('Clear command detail')}>
        <h3>{clearCommand.target.media_type} {tr('clear:')} {clearCommand.status}</h3>
        <dl>
          <dt>{tr('Command ID')}</dt><dd>{clearCommand.id}</dd>
          <dt>{tr('Whole media domain')}</dt><dd>{clearCommand.target.media_type}</dd>
          <dt>{tr('Attempts / priority')}</dt><dd>{clearCommand.attempts} / {clearCommand.priority}</dd>
          <dt>{tr('Created')}</dt><dd>{commandDate(clearCommand.created_at)}</dd>
          <dt>{tr('Started')}</dt><dd>{commandDate(clearCommand.started_at)}</dd>
          <dt>{tr('Completed')}</dt><dd>{commandDate(clearCommand.completed_at)}</dd>
          <dt>{tr('Next attempt')}</dt><dd>{clearTerminal(clearCommand) ? tr('No further attempt') : commandDate(clearCommand.next_attempt_at)}</dd>
          <dt>{tr('Error')}</dt><dd>{clearCommand.error_code ?? tr('No recorded error')}</dd>
          <dt>{tr('Records removed')}</dt><dd>{clearCommand.status === 'succeeded' ? clearCommand.records_removed : tr('No successful clear result from this command')}</dd>
        </dl>
        {#if clearCommand.status === 'succeeded'}<p>{tr('Clear completed. Refresh blocklist to update the current filtered list.')}</p>{/if}
        {#if clearTerminal(clearCommand)}
          <button type="button" disabled={clearBusy || clearUncertain} onclick={() => (deleteClearHistory = true)}>{tr('Delete clear command history')}</button>
        {:else}
          <button type="button" disabled={clearBusy || clearUncertain} onclick={() => clearAction('cancel')}>{tr('Cancel clear command')}</button>
          <p>{tr('Cancellation can prevent a queued clear. It cannot undo a clear that already committed.')}</p>
        {/if}
      </section>
    {/if}
    {#if deleteClearHistory}
      <section class="confirmation" aria-label={tr('Confirm clear history deletion')} {@attach confirming(() => { if (!clearBusy) deleteClearHistory = false; })}>
        <p>{tr('Delete only this terminal clear command history? Removed blocklist entries stay removed.')}</p>
        <button type="button" disabled={clearBusy || clearUncertain} onclick={() => clearAction('delete')}>{tr('Confirm delete clear history')}</button>
        <button type="button" disabled={clearBusy} onclick={() => (deleteClearHistory = false)}>{tr('Keep clear history')}</button>
      </section>
    {/if}
  </section>

  {#if detailModal}
    <BlocklistDetailsModal
      entry={detailModal.entry}
      disabled={busy || uncertain || !ready}
      onremove={entry => {
        const opener = detailModal?.opener ?? null;
        confirmation = { ids: [entry.id], single: true, opener };
      }}
      onclose={() => {
        const opener = detailModal?.opener;
        detailModal = null;
        opener?.focus();
      }}
    />
  {/if}

  {#if optionsOpen}
    <BlocklistOptionsModal
      options={tableOptions}
      onsave={next => {
        const pageSizeChanged = next.pageSize !== tableOptions.pageSize;
        tableOptions = next;
        saveBlocklistTableOptions(next);
        if (pageSizeChanged) {
          query = buildQuery(0);
          void load();
        }
      }}
      onclose={() => {
        optionsOpen = false;
        optionsOpener?.focus();
      }}
    />
  {/if}

  {#if filterOpen}
    <BlocklistFilterModal
      preset={filterPreset}
      {customFilterId}
      {customFilters}
      onapply={next => {
        const presetChanged = next.preset !== filterPreset;
        if (customFilterId !== next.customFilterId) selected = [];
        filterPreset = next.preset;
        customFilterId = next.customFilterId;
        if (presetChanged) {
          query = buildQuery(0);
          void load();
        }
      }}
      onsavecustom={next => {
        if (customFilterId) {
          const updated = next.find(item => item.id === customFilterId);
          if (JSON.stringify(updated?.conditions) !== JSON.stringify(activeCustomFilter?.conditions)) selected = [];
          if (!updated) customFilterId = '';
        }
        customFilters = next;
        saveBlocklistCustomFilters(next);
      }}
      onclose={() => {
        filterOpen = false;
        filterOpener?.focus();
      }}
    />
  {/if}
</section>

<style>
  .heading { display: flex; justify-content: space-between; align-items: start; gap: 1rem; }
  .header-actions { display: flex; flex-wrap: wrap; gap: .5rem; align-items: center; }
  .header-actions button, .icon-btn { display: inline-flex; align-items: center; gap: .35rem; }
  .filters { max-width: none; }
  fieldset { display: flex; gap: .85rem; flex-wrap: wrap; border: 1px solid var(--line, #cbd5de); padding: 1rem; align-items: end; }
  fieldset label { flex: 1 1 11rem; min-width: 0; }
  legend { font-weight: 700; }
  .active-chips { display: flex; flex-wrap: wrap; gap: .5rem; margin-bottom: .75rem; }
  .chip {
    display: inline-flex;
    align-items: center;
    padding: .15rem .55rem;
    border-radius: 999px;
    border: 1px solid var(--line, #b4c3d0);
    background: #eef2f6;
    color: #243746;
    font-size: .82rem;
    font-weight: 600;
  }
  :global(html[data-theme="dark"]) .chip { background: #243444; color: #e6eef5; border-color: #6b8196; }
  .surface { background: var(--panel, #fff); border: 1px solid var(--line, #cbd5de); padding: 1.25rem; }
  .clear-section { margin: 1rem 0; }
  .clear-section ul { padding-left: 1rem; }
  .clear-section li { margin: .4rem 0; overflow-wrap: anywhere; }
  .clear-section li button { overflow-wrap: anywhere; max-width: 100%; }
  .table-toolbar { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: .6rem; margin-bottom: .75rem; }
  .table-toolbar p { margin: 0; }
  .scroll { overflow: auto; }
  table { width: 100%; border-collapse: collapse; text-align: left; }
  th, td { padding: .7rem .5rem; border-bottom: 1px solid var(--line, #dce3e9); vertical-align: top; }
  td input { width: auto; }
  .sort-btn { border: 0; background: transparent; padding: .15rem .25rem; font-weight: 700; color: inherit; text-align: left; }
  .title-btn { text-align: left; font-weight: 600; }
  .row-actions { display: flex; flex-wrap: wrap; gap: .4rem; align-items: center; }
  .pill {
    display: inline-flex;
    align-items: center;
    gap: .3rem;
    padding: .15rem .45rem;
    border-radius: 999px;
    border: 1px solid transparent;
    font-size: .8rem;
    font-weight: 600;
    white-space: nowrap;
  }
  .tone-info { background: #e6f0fc; color: #13437f; border-color: #8cb5e8; }
  .tone-success { background: #e4f5ea; color: #11552c; border-color: #7fc79a; }
  .tone-neutral { background: #eef2f6; color: #33485a; border-color: #b4c3d0; }
  :global(html[data-theme="dark"]) .tone-info { background: #1c3554; color: #c4e0ff; border-color: #5d97d6; }
  :global(html[data-theme="dark"]) .tone-success { background: #153924; color: #b8f2ca; border-color: #58b67b; }
  :global(html[data-theme="dark"]) .tone-neutral { background: #243444; color: #d7e3ee; border-color: #6b8196; }
  small { display: block; overflow-wrap: anywhere; color: var(--muted, #596b7b); }
  .danger { color: var(--danger, #a12637); }
  .actions { margin-top: 1rem; display: flex; flex-wrap: wrap; gap: .5rem; }
  .confirmation { padding: 1rem; border-left: 3px solid #a12637; background: #fff0f2; margin-top: 1rem; }
  @media (max-width: 700px) {
    .heading { flex-wrap: wrap; }
    .surface { padding: 1rem; }
  }
</style>
