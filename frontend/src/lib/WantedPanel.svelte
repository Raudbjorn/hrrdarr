<script lang="ts">
  import { refreshOn } from './realtime';
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { confirmation } from './confirmation';

  const tr = useTranslation();
  // Wanted lists: read-only pages from the native Wanted API plus explicit search admission.
  // Nothing here retries a write automatically; an uncertain search is resent only as the SAME
  // request after the user asks, which the server reads back instead of admitting twice.
  import { onMount, untrack } from 'svelte';
  import type {
    ApiPage,
    ClientSelection,
    Episode,
    MediaDomain,
    MediaTarget,
    MovieWantedItem,
    Provider,
    TvWantedItem,
    WantedKind,
    WantedPage,
    WantedProgressItem,
    WantedSearchInput,
    WantedSearchReceipt,
  } from './api.generated';
  import { createWantedSearch, getEpisode, getWantedProgress, listProviders, listWanted, monitorEpisodes, monitorMovies } from './api';
  import { eligibleDownloadClient, indexerScope, isIndexer, mergeProviderPages } from './provider-draft';
  import {
    availabilityLabel,
    cutoffLabel,
    defaultOptions,
    episodeLabel,
    formatDate,
    lastSearchLabel,
    MAX_WANTED_SEARCH_TARGETS,
    monitoredLabel,
    receiptSummary,
    retainVisible,
    sameWantedWork,
    savedWantedOptions,
    searchBody,
    seasonPackGroups,
    selectedIds,
    sortChoices,
    WANTED_PAGE_SIZES,
    wantedQuery,
    type WantedOptions,
  } from './wanted-view';
  import SavedViews from './SavedViews.svelte';
  import ReleaseSearchPanel from './ReleaseSearchPanel.svelte';
  import InteractiveImportModal from './InteractiveImportModal.svelte';
  import EpisodeDialog from './EpisodeDialog.svelte';
  import { libraryHash, receiptHash } from './routes';
  import { completeSelection } from './saved-views';

  type Item = TvWantedItem | MovieWantedItem;
  // The native monitor request accepts at most 100 distinct IDs in one operation.
  const monitorLimit = 100;
  let captured = $state<number[] | null>(null);
  let choosing = $state(false);
  function clearSelection() { selection = new Set(); captured = null; }

  let { kind, onkind, onsettings = () => {} }: {
    kind: WantedKind;
    onkind: (kind: WantedKind) => void;
    onsettings?: (domain: MediaDomain) => void;
  } = $props();

  let interactiveTarget = $state<{ target: MediaTarget; label: string } | null>(null);
  let interactiveImportOpen = $state(false);
  let importOpener = $state<HTMLButtonElement>();

  let episodeModal = $state<{ episode: Episode; series: string } | null>(null);
  let episodeLoading = $state(false);
  let episodeError = $state('');
  let episodeOpener: HTMLButtonElement | undefined;
  let episodeEpoch = 0;

  let domain = $state<MediaDomain>('tv');
  let options = $state<WantedOptions>(defaultOptions('tv'));
  let page = $state<WantedPage<Item> | null>(null);
  let loading = $state(false);
  let loadError = $state('');
  let selection = $state<Set<number>>(new Set());
  let providers = $state<ApiPage<Provider> | null>(null);
  let providerOffset = $state(0);
  let providerError = $state('');
  let providerLoading = $state(false);
  let knownProviders = $state<Provider[]>([]);
  let indexerId = $state('all');
  let clientId = $state('');
  let searching = $state(false);
  let searchingRowId = $state<number | null>(null);
  let pending = $state<{ domain: MediaDomain; body: WantedSearchInput; rowId: number | null } | null>(null);
  let uncertain = $state(false);
  // A discarded uncertain request keeps its identity: the same work must not be admitted twice.
  let discarded = $state<{ domain: MediaDomain; body: WantedSearchInput } | null>(null);
  // The filter the visible page was loaded with; a search is authorized only for that filter.
  let loadedQuery = $state('');
  let searchError = $state('');
  let receipt = $state<WantedSearchReceipt | null>(null);
  let confirmAll = $state(false);
  let statuses = $state<WantedProgressItem[]>([]);
  let statusLoading = $state(false);
  let statusError = $state('');
  const statusPageSize = 25;
  let statusOffset = $state(0);
  let statusVersion = 0;
  let monitoring = $state(false);
  let monitorNotice = $state('');
  let monitorError = $state('');
  let readVersion = 0;
  let alive = true;

  const noun = $derived(domain === 'tv' ? 'episodes' : 'movies');
  const listName = $derived(kind === 'missing' ? `Missing ${noun}` : `Cutoff unmet ${noun}`);
  const visibleIds = $derived(page?.items.map((item) => item.target.id) ?? []);
  const allVisibleSelected = $derived(visibleIds.length > 0 && visibleIds.every((id) => selection.has(id)));
  const allIndexers = $derived(indexerId === 'all');
  const indexer = $derived(allIndexers ? null : knownProviders.find((p) => p.id === indexerId) ?? null);
  const client = $derived(allIndexers ? null : knownProviders.find((p) => p.id === clientId) ?? null);
  const indexers = $derived(
    knownProviders.filter(
      (p) => p.enabled && isIndexer(p) && indexerScope(p, domain)?.enable_automatic_search !== false && indexerScope(p, domain) !== null,
    ),
  );
  const clients = $derived(knownProviders.filter((p) => eligibleDownloadClient(p, domain, indexer)));
  const currentQuery = $derived(wantedQuery(domain, kind, options));
  const busy = $derived(loading || searching || monitoring || choosing);
  let refreshDue = $state(false);
  const currentResults = $derived(!!page && !loadError && currentQuery === loadedQuery);
  const searchReady = $derived(
    (allIndexers ? indexers.length > 0 : !!indexer) && (!clientId || !!client) && !busy && !uncertain && pending === null && currentResults,
  );

  const tv = (item: Item): item is TvWantedItem => item.target.media_type === 'episode';
  const movie = (item: Item): item is MovieWantedItem => item.target.media_type === 'movie';
  const rowName = (item: Item) =>
    tv(item) ? `${item.series_title} ${episodeLabel(item)} ${item.title}` : `${item.title} (${item.year ?? 'year unknown'})`;

  const selectedTvItems = $derived.by(() => {
    if (domain !== 'tv' || !page) return [] as TvWantedItem[];
    return page.items.filter((item): item is TvWantedItem => tv(item) && selection.has(item.target.id));
  });
  const completeTvSelectionVisible = $derived(
    selectedTvItems.length > 0 && selectedTvItems.length === selection.size,
  );
  const packGroups = $derived(
    domain === 'tv' && page && completeTvSelectionVisible ? seasonPackGroups(page.items.filter(tv), selection) : [],
  );
  const singleSeriesSelected = $derived.by(() => {
    if (!completeTvSelectionVisible) return null;
    const first = selectedTvItems[0];
    if (!Number.isSafeInteger(first.series_id) || first.series_id <= 0) return null;
    return selectedTvItems.every((row) => row.series_id === first.series_id) ? first : null;
  });
  const singleSeasonSelected = $derived.by(() => {
    if (!singleSeriesSelected) return null;
    return selectedTvItems.every((row) => row.season === singleSeriesSelected.season) ? singleSeriesSelected : null;
  });

  async function openEpisode(item: TvWantedItem, button: HTMLButtonElement) {
    const epoch = ++episodeEpoch;
    episodeOpener = button;
    episodeLoading = true;
    episodeError = '';
    const result = await getEpisode(item.target.id);
    if (!alive || epoch !== episodeEpoch) return;
    episodeLoading = false;
    if (!result.ok) {
      episodeError = result.error;
      return;
    }
    episodeModal = { episode: result.data, series: item.series_title };
  }

  function closeEpisode() {
    episodeModal = null;
    episodeOpener?.focus();
  }

  async function load() {
    refreshDue = false;
    const version = ++readVersion, scope = domain, list = kind, query = wantedQuery(scope, list, options);
    loading = true;
    loadError = '';
    const result = await listWanted<Item>(scope, list, query);
    if (!alive || version !== readVersion) return;
    loading = false;
    if (!result.ok) { loadError = result.error; return; }
    if (result.data.media_type !== scope || result.data.kind !== list) {
      loadError = 'Unexpected Wanted response for this list.';
      return;
    }
    // Monitoring changes can remove the last row on a later page.
    if (options.offset && !result.data.items.length) {
      update({ offset: 0 });
      return;
    }
    page = result.data;
    loadedQuery = query;
    if (captured) {
      if (page.total !== captured.length || !page.items.every((item, i) => item.target.id === captured?.[page!.offset + i])) {
        clearSelection();
        monitorError = 'The result changed. Select the current matches again.';
      }
    } else {
      selection = retainVisible(selection, result.data.items.map((item) => item.target.id));
    }
  }

  async function loadProviders(offset = 0) {
    providerLoading = true;
    providerError = '';
    const result = await listProviders(offset);
    if (!alive) return;
    providerLoading = false;
    if (result.ok) {
      providers = result.data;
      providerOffset = offset;
      knownProviders = mergeProviderPages(knownProviders, result.data.items);
    } else {
      providerError = result.error;
    }
  }

  function resetScope() {
    ++readVersion;
    ++episodeEpoch;
    page = null;
    clearSelection();
    choosing = false;
    confirmAll = false;
    monitorNotice = '';
    monitorError = '';
    interactiveTarget = null;
    episodeModal = null;
    episodeLoading = false;
    episodeError = '';
  }

  function changeDomain(next: MediaDomain) {
    // An unreconciled request keeps its own domain; switching would retarget a retained body.
    if (next === domain || busy || uncertain || pending !== null) return;
    domain = next;
    options = defaultOptions(next);
    indexerId = 'all';
    clientId = '';
    receipt = null;
    statuses = [];
    searchError = '';
    resetScope();
    void load();
  }

  function update(patch: Partial<WantedOptions>, keepOffset = false) {
    if (busy) return;
    ++episodeEpoch;
    episodeLoading = false;
    episodeError = '';
    episodeModal = null;
    options = { ...options, ...patch, ...(keepOffset ? {} : { offset: 0 }) };
    if (!keepOffset) { clearSelection(); monitorError = monitorNotice = ''; page = null; }
    confirmAll = false;
    void load();
  }

  async function selectMatches() {
    if (busy || !currentResults || !page || page.total > monitorLimit) return;
    const visible = page, scope = domain, list = kind, version = readVersion;
    choosing = true;
    monitorError = monitorNotice = '';
    clearSelection();
    const result = await listWanted<Item>(scope, list, wantedQuery(scope, list, { ...options, offset: 0, limit: monitorLimit }));
    if (!alive || version !== readVersion || scope !== domain || list !== kind) return;
    choosing = false;
    if (!result.ok) { monitorError = result.error; return; }
    const full = result.data;
    const ids =
      full.media_type === scope && full.kind === list && full.monitored === options.monitored &&
      full.sort === options.sort && full.direction === options.direction
        ? completeSelection(visible, full, monitorLimit, (item) =>
            item?.target?.media_type === (scope === 'tv' ? 'episode' : 'movie') ? item.target.id : undefined)
        : null;
    if (!ids) { monitorError = 'The result changed or was incomplete. Reload the list and select again.'; return; }
    captured = ids;
    selection = new Set(ids);
  }

  function toggle(id: number) {
    const next = new Set(selection);
    if (next.has(id)) next.delete(id); else next.add(id);
    selection = next;
  }

  function toggleAll() {
    const next = new Set(selection);
    for (const id of visibleIds) { if (allVisibleSelected) next.delete(id); else next.add(id); }
    selection = next;
  }

  function clientSelection(): ClientSelection {
    return client ? { kind: 'explicit', provider_id: client.id, provider_revision: client.revision } : { kind: 'default' };
  }

  async function submit(scope: MediaDomain, body: WantedSearchInput, rowId: number | null = null) {
    // A discarded uncertain request may already have been admitted; the same work is resent with
    // its original identity so the server reads it back instead of admitting it twice.
    const sent = discarded && discarded.domain === scope && sameWantedWork(discarded.body, body)
      ? { ...body, request_id: discarded.body.request_id }
      : body;
    searching = true;
    searchingRowId = rowId;
    searchError = '';
    confirmAll = false;
    pending = { domain: scope, body: sent, rowId };
    const result = await createWantedSearch(scope, sent);
    if (!alive) return;
    searching = false;
    searchingRowId = null;
    if (result.ok) {
      statuses = [];
      statusOffset = 0;
      receipt = result.data;
      pending = null;
      uncertain = false;
      discarded = null;
      if (rowId === null) clearSelection();
      await readStatuses();
      void load();
      return;
    }
    searchError = result.code === 'wanted_search_target_limit'
      ? 'This selection is too large. Select fewer titles or use Search all to search in batches.'
      : result.code === 'command_history_full'
        ? 'The queue has too little space. Wait for commands to finish and try again.'
        : `${result.error}${result.code ? ` (${result.code})` : ''}`;
    // A missing status, server failure or timeout does not prove nothing was admitted.
    uncertain = !result.status || result.status >= 500;
    if (!uncertain) pending = null;
  }

  function searchRow(item: Item) {
    if (!searchReady) return;
    void submit(
      domain,
      searchBody(crypto.randomUUID(), kind, { kind: 'ids', ids: [item.target.id] }, allIndexers ? null : indexer, clientSelection()),
      item.target.id,
    );
  }

  function searchSelected() {
    if (!searchReady) return;
    const ids = selectedIds(selection);
    if (!ids.length || ids.length > MAX_WANTED_SEARCH_TARGETS) return;
    void submit(domain, searchBody(crypto.randomUUID(), kind, { kind: 'ids', ids }, allIndexers ? null : indexer, clientSelection()));
  }

  function searchAll() {
    if (!searchReady) return;
    const scope = domain === 'movies' && kind === 'missing' && options.availability !== 'all'
      ? { kind: 'all' as const, monitored: options.monitored, availability: options.availability }
      : { kind: 'all' as const, monitored: options.monitored };
    void submit(domain, searchBody(crypto.randomUUID(), kind, scope, allIndexers ? null : indexer, clientSelection()));
  }

  async function searchGroup(scope: 'season' | 'series') {
    const row = scope === 'season' ? singleSeasonSelected : singleSeriesSelected;
    if (!row || !searchReady || busy) return;
    const label = scope === 'season' ? `${row.series_title}, season ${row.season}` : row.series_title;
    if (!await confirmAction(`Search ${listName.toLowerCase()} across ${label} on ${indexer ? indexer.name : 'all enabled indexers'}? Includes monitored, aired episodes beyond this page. Each accepted episode may start a download.`)) return;
    const request = scope === 'season'
      ? { kind: 'season' as const, series_id: row.series_id, season: row.season }
      : { kind: 'series' as const, series_id: row.series_id };
    void submit('tv', searchBody(crypto.randomUUID(), kind, request, allIndexers ? null : indexer, clientSelection()));
  }

  async function readStatuses() {
    const current = receipt;
    if (!current) return;
    const version = ++statusVersion;
    statusLoading = true;
    statusError = '';
    const result = await getWantedProgress(current.media_type, current.request_id);
    if (!alive || version !== statusVersion) return;
    statusLoading = false;
    if (receipt?.request_id !== current.request_id) return;
    if (!result.ok) { statusError = result.error; return; }
    if (result.data.request_id !== current.request_id || result.data.media_type !== current.media_type) {
      statusError = 'The progress response belongs to another request.';
      return;
    }
    statuses = result.data.commands;
  }

  async function setMonitored(monitored: boolean) {
    const ids = selectedIds(selection);
    if (!ids.length || ids.length > monitorLimit || busy || !currentResults) return;
    monitoring = true;
    monitorNotice = '';
    monitorError = '';
    const result = domain === 'tv' ? await monitorEpisodes(ids, monitored) : await monitorMovies(ids, monitored);
    if (!alive) return;
    monitoring = false;
    if (!result.ok) { monitorError = `${result.error} Reload the list before another change.`; return; }
    // A successful status alone does not establish that every requested owner
    // was updated. Never report a partial or wrong-domain receipt as a full save.
    if (!Array.isArray(result.data) || result.data.length !== ids.length ||
       !ids.every((id) => result.data.some((row) => row?.id === id && row.monitored === monitored &&
         (domain === 'tv' ? 'series_id' in row : 'media_type' in row && row.media_type === 'movies')))) {
      clearSelection();
      monitorError = 'The update returned unexpected targets. Reload the list and verify monitoring before retrying.';
      return;
    }
    monitorNotice = `${monitored ? 'Monitored' : 'Unmonitored'} ${ids.length} ${ids.length === 1 ? noun.slice(0, -1) : noun}.${domain === 'tv' && monitored ? ' Episodes under an unmonitored series stay effectively unmonitored.' : ''}`;
    clearSelection();
    void load();
  }

  const statusCounts = $derived(
    statuses.reduce<Record<string, number>>(
      (counts, row) => ({ ...counts, [row.status ?? 'history unavailable']: (counts[row.status ?? 'history unavailable'] ?? 0) + 1 }),
      {},
    ),
  );

  const diagnostics = $derived.by(() => {
    const d = page?.diagnostics;
    if (!d) return [];
    return [
      [d.unknown_air_date, 'unknown air date'],
      [d.unknown_series_runtime, 'unknown series runtime'],
      [d.unknown_year, 'unknown year'],
      [d.unknown_cutoff, 'unknown current quality or cutoff'],
    ].filter((entry): entry is [number, string] => typeof entry[0] === 'number' && entry[0] > 0);
  });

  $effect(() => {
    kind;
    untrack(() => {
      resetScope();
      options = { ...defaultOptions(domain), monitored: options.monitored };
      receipt = null;
      statuses = [];
      void load();
    });
  });

  $effect(() => {
    if (refreshDue && !busy && !pending && !document.hidden) untrack(() => void load());
  });

  onMount(() => {
    alive = true;
    const invalidate = () => {
      if (document.hidden) return;
      if (busy || pending) refreshDue = true;
      else void load();
    };
    document.addEventListener('visibilitychange', invalidate);
    const unsubscribe = refreshOn(['wanted/missing', 'wanted/cutoff', 'series', 'movie', 'episode', 'episodefile', 'moviefile'], invalidate, 30_000);
    void loadProviders();
    return () => { document.removeEventListener('visibilitychange', invalidate); unsubscribe(); alive = false; ++readVersion; ++episodeEpoch; };
  });
</script>

{#snippet heldBy(item: Item)}{#if item.held_by}<small class="held">{tr('Held by')} <a href={receiptHash(item.held_by.receipt_id)}>{item.held_by.title}</a></small>{/if}{/snippet}

<section class="wanted" aria-labelledby="wanted-heading">
  <h1 id="wanted-heading">{tr('Wanted')}</h1>
  <div class="bar">
    <nav aria-label={tr('Wanted lists')}>
      <button aria-pressed={kind === 'missing'} disabled={busy} onclick={() => onkind('missing')}>{tr('Missing')}</button>
      <button aria-pressed={kind === 'cutoff'} disabled={busy} onclick={() => onkind('cutoff')}>Cutoff unmet</button>
    </nav>
    <nav aria-label={tr('Wanted media type')}>
      <button aria-pressed={domain === 'tv'} disabled={busy || uncertain || pending !== null} onclick={() => changeDomain('tv')}>{tr('TV')}</button>
      <button aria-pressed={domain === 'movies'} disabled={busy || uncertain || pending !== null} onclick={() => changeDomain('movies')}>{tr('Movies')}</button>
    </nav>
    <button
      type="button"
      bind:this={importOpener}
      title={tr('Manual / Interactive Import')}
      disabled={busy}
      onclick={() => { interactiveImportOpen = true; }}
    >{tr('Interactive Import')}</button>
  </div>
  <p class="muted">{kind === 'missing'
    ? domain === 'tv' ? 'Episodes without an associated file whose air time plus series runtime has passed. Specials are included.' : tr('Library movies with a known year and no associated file, including movies not yet available.')
    : `${domain === 'tv' ? 'Episodes (excluding specials)' : 'Movies'} whose current file quality is below the profile cutoff. Custom format scores do not affect this list.`}</p>

  <form class="filters" aria-label={tr('Wanted filters')} onsubmit={(event) => event.preventDefault()}>
    <label>{tr('Monitoring')}<select aria-label={tr('Monitoring filter')} value={options.monitored} disabled={busy} onchange={(e) => update({ monitored: e.currentTarget.value as WantedOptions['monitored'] })}><option value="monitored">{tr('Monitored')}</option><option value="unmonitored">{tr('Unmonitored')}</option><option value="all">{tr('All')}</option></select></label>
    <label>{tr('Sort by')}<select aria-label={tr('Sort by')} value={options.sort} disabled={busy} onchange={(e) => update({ sort: e.currentTarget.value as WantedOptions['sort'] })}>{#each sortChoices(domain, kind) as choice (choice.value)}<option value={choice.value}>{choice.label}</option>{/each}</select></label>
    <label>Direction<select aria-label={tr('Sort direction')} value={options.direction} disabled={busy} onchange={(e) => update({ direction: e.currentTarget.value as WantedOptions['direction'] })}><option value="asc">{tr('Ascending')}</option><option value="desc">{tr('Descending')}</option></select></label>
    {#if domain === 'movies' && kind === 'missing'}<label>{tr('Availability')}<select aria-label={tr('Availability filter')} value={options.availability} disabled={busy} onchange={(e) => update({ availability: e.currentTarget.value as WantedOptions['availability'] })}><option value="all">{tr('All')}</option><option value="available">{tr('Available')}</option><option value="unavailable">{tr('Not yet available')}</option></select></label>{/if}
    <label>{tr('Page size')}<select aria-label={tr('Page size')} value={String(options.limit)} disabled={busy} onchange={(e) => update({ limit: Number(e.currentTarget.value) })}>{#each WANTED_PAGE_SIZES as size (size)}<option value={String(size)}>{size}</option>{/each}</select></label>
    <button type="button" disabled={busy} onclick={() => load()}>{tr('Reload list')}</button>
  </form>

  <SavedViews
    label="Wanted"
    scope={`wanted.${domain}.${kind}`}
    legacyKey={`hrrdarr.wanted.v1.${domain}.${kind}`}
    disabled={busy || uncertain || !!pending}
    current={() => options}
    decode={(value) => savedWantedOptions(JSON.stringify(value) ?? '', domain, kind)}
    apply={(saved) => update(saved)}
    reset={() => update(defaultOptions(domain))}
  />
  {#if loading}<p role="status">{tr('Loading')} {listName.toLowerCase()}…</p>{/if}
  {#if loadError}<p role="alert" class="error">{tr(loadError)}</p><button disabled={busy} onclick={() => load()}>{tr('Retry loading list')}</button>{/if}
  {#if episodeLoading}<p role="status">{tr('Loading episode details…')}</p>{/if}
  {#if episodeError}<p role="alert" class="error">{episodeError}</p>{/if}
  {#if diagnostics.length}<p role="note">{tr('Not listed because a required fact is unknown:')} {diagnostics.map(([count, label]) => `${count} with ${label}`).join('; ')}.</p>{/if}

  {#if page}
    <p class="muted" aria-live="polite">{page.total === 0 ? `No ${listName.toLowerCase()} for this filter.` : `Showing ${page.offset + 1}–${Math.min(page.offset + page.items.length, page.total)} of ${page.total} ${listName.toLowerCase()}.`} {selection.size} selected {captured ? 'across all pages' : 'on this page'}.</p>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users must be able to scroll across columns.) -->
    <div class="table-scroll" role="region" aria-label={tr('{0} results', { 0: listName })} tabindex="0">
      <table aria-label={listName} aria-busy={loading}>
        <thead>
          <tr>
            <th scope="col"><label><input type="checkbox" aria-label={tr('Select all on this page')} checked={allVisibleSelected} indeterminate={visibleIds.some((id) => selection.has(id)) && !allVisibleSelected} disabled={busy || !currentResults || !visibleIds.length} onchange={toggleAll} /><span class="narrow">{tr('Select all on this page')}</span></label></th>
            {#if domain === 'tv'}
              <th scope="col">{tr('Series')}</th>
              <th scope="col">{tr('Episode')}</th>
              <th scope="col">{tr('Title')}</th>
              <th scope="col">{tr('Air date')}</th>
            {:else}
              <th scope="col">{tr('Title')}</th>
              <th scope="col">{tr('Year')}</th>
              <th scope="col">{tr('Releases')}</th>
              {#if kind === 'missing'}<th scope="col">{tr('Availability')}</th>{/if}
            {/if}
            <th scope="col">{tr('Last searched')}</th>
            <th scope="col">{tr('Monitoring')}</th>
            {#if kind === 'cutoff'}<th scope="col">{tr('Current quality')}</th>{/if}
            <th scope="col">{tr('Actions')}</th>
          </tr>
        </thead>
        <tbody>
          {#each page.items as item (`${item.target.media_type}:${item.target.id}`)}
            <tr>
              <td><label><input type="checkbox" aria-label={tr('Select {0}', { 0: rowName(item) })} checked={selection.has(item.target.id)} disabled={busy || !currentResults} onchange={() => toggle(item.target.id)} /><span class="narrow">{tr('Select')}</span></label></td>
              {#if tv(item)}
                <td data-label="Series">
                  {#if Number.isSafeInteger(item.series_id) && item.series_id > 0}
                    <a href={libraryHash('tv', item.series_id)}>{item.series_title}</a>
                  {:else}
                    {item.series_title}
                  {/if}
                </td>
                <td data-label="Episode">
                  <button
                    type="button"
                    class="episode-link"
                    aria-busy={episodeLoading}
                    aria-haspopup="dialog"
                    onclick={(e) => void openEpisode(item, e.currentTarget)}
                  >{episodeLabel(item)}</button>
                </td>
                <td data-label="Title">
                  <button
                    type="button"
                    class="episode-link"
                    aria-busy={episodeLoading}
                    aria-haspopup="dialog"
                    onclick={(e) => void openEpisode(item, e.currentTarget)}
                  >{item.title}</button>{@render heldBy(item)}
                </td>
                <td data-label="Air date">{formatDate(item.air_date_utc)}</td>
              {:else if movie(item)}
                <td data-label="Title">
                  <a href={libraryHash('movies', item.target.id)}>{item.title}</a>{@render heldBy(item)}
                </td>
                <td data-label="Year">{item.year ?? tr('Unknown')}</td>
                <td data-label="Releases"><small>Cinemas {formatDate(item.in_cinemas)} {tr('· Digital')} {formatDate(item.digital_release)} {tr('· Physical')} {formatDate(item.physical_release)}</small></td>
                {#if kind === 'missing'}<td data-label="Availability">{availabilityLabel(item)}</td>{/if}
              {/if}
              <td data-label="Last searched">{#if item.last_search_time}<time datetime={item.last_search_time}>{lastSearchLabel(item)}</time>{:else}{lastSearchLabel(item)}{/if}</td>
              <td data-label="Monitoring">{monitoredLabel(item)}</td>
              {#if kind === 'cutoff'}<td data-label="Current quality">{cutoffLabel(item)}{#if item.file}<small class="path">{tr('File')} {item.file.id}</small>{/if}</td>{/if}
              <td data-label="Actions">
                <div class="row-actions">
                  <button
                    type="button"
                    disabled={!searchReady}
                    aria-label={tr('Auto search {0}', { 0: rowName(item) })}
                    onclick={() => searchRow(item)}
                  >{searchingRowId === item.target.id ? tr('Searching…') : tr('Auto search')}</button>
                  <button
                    type="button"
                    disabled={busy}
                    aria-pressed={interactiveTarget?.target.media_type === item.target.media_type && interactiveTarget?.target.id === item.target.id}
                    onclick={() => { interactiveTarget = { target: item.target, label: rowName(item) }; }}
                  >{tr('Interactive search for')} {rowName(item)}</button>
                </div>
              </td>
            </tr>
          {:else}
            <tr><td colspan={domain === 'tv' && kind === 'cutoff' ? 9 : 8}>{loading ? tr('Loading…') : `Nothing ${kind === 'missing' ? 'missing' : 'below cutoff'} here.`}</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
    {#if page.total > page.limit}
      <div class="pagination">
        <button disabled={busy || page.offset === 0} onclick={() => update({ offset: Math.max(0, options.offset - options.limit) }, true)}>{tr('Previous Wanted page')}</button>
        <button disabled={busy || page.offset + page.limit >= page.total} onclick={() => update({ offset: options.offset + options.limit }, true)}>{tr('Next Wanted page')}</button>
      </div>
    {/if}
    <div class="actions" aria-label="Selection actions" role="group">
      {#if page.total > page.limit}
        {#if page.total <= monitorLimit}
          <button disabled={busy || !currentResults} onclick={selectMatches}>{tr('Select all')} {page.total} {tr('matches')}</button>
        {:else}
          <p>{tr('Monitoring accepts up to')} {monitorLimit} {tr('items at once. Narrow this list or select a page.')}</p>
        {/if}
      {/if}
      {#if choosing}<p role="status">{tr('Checking all matches…')}</p>{/if}
      {#if captured}<button disabled={busy} onclick={clearSelection}>{tr('Clear selection')}</button>{/if}
      <button disabled={busy || !currentResults || !selection.size} onclick={() => setMonitored(true)}>{tr('Monitor selected')}</button>
      <button disabled={busy || !currentResults || !selection.size} onclick={() => setMonitored(false)}>{tr('Unmonitor selected')}</button>
    </div>
    {#if monitoring}<p role="status">{tr('Saving monitoring…')}</p>{/if}
    {#if monitorNotice}<p role="status">{monitorNotice}</p>{/if}
    {#if monitorError}<p role="alert" class="error">{monitorError}</p>{/if}
  {/if}

  {#if interactiveTarget}
    <div class="interactive-panel">
      <button type="button" onclick={() => { interactiveTarget = null; }}>{tr('Close interactive search')}</button>
      {#key `${interactiveTarget.target.media_type}:${interactiveTarget.target.id}`}
        <ReleaseSearchPanel target={interactiveTarget.target} label={interactiveTarget.label} initialSearch="interactive" {onsettings} />
      {/key}
    </div>
  {/if}

  {#if interactiveImportOpen}
    <InteractiveImportModal
      {domain}
      onclose={() => { interactiveImportOpen = false; importOpener?.focus(); }}
      oncomplete={() => { void load(); }}
    />
  {/if}

  {#if episodeModal}
    <EpisodeDialog
      episode={episodeModal.episode}
      series={episodeModal.series}
      onclose={closeEpisode}
      {onsettings}
    />
  {/if}

  <section class="search" aria-label={tr('Wanted search')}>
    <h2>{tr('Search')}</h2>
    <p>{tr('Searches run as automatic user searches: the best accepted release is downloaded. User searches bypass background availability and delay rules. Last searched updates once the indexer has been queried, even when it answers with an error; RSS sync and grabs do not change it.')}{domain === 'tv' ? ' When multiple episodes from the same season are searched together, hrrdarr groups them for season-pack lookup and skips redundant sibling downloads when a pack covers them.' : ''}</p>
    {#if providerLoading}<p role="status">{tr('Loading providers…')}</p>{/if}
    {#if providerError}<p role="alert" class="error">{providerError}</p>{/if}
    <fieldset disabled={searching || uncertain || pending !== null}>
      <legend>{tr('Search providers')}</legend>
      {#if domain === 'tv'}
        <p>{tr('Select episodes from one season or series to expand the search across this list. Group searches include only monitored episodes in monitored seasons after airing ends.')}</p>
        {#if packGroups.length}
          <p role="status" class="pack-summary">{tr('Season-pack grouping active:')} {packGroups.map((g) => `${g.seriesTitle} S${String(g.season).padStart(2, '0')} (${g.episodeIds.length} episodes)`).join(', ')}.</p>
        {/if}
      {/if}
      <label>Wanted search indexer<select bind:value={indexerId} onchange={() => { clientId = ''; }}><option value="">{tr('Choose an indexer')}</option><option value="all">{tr('All enabled indexers')}</option>{#each indexers as provider (provider.id)}<option value={provider.id}>{provider.name}</option>{/each}</select></label>
      <label>{tr('Wanted download client')}<select disabled={allIndexers} bind:value={clientId}><option value="">{tr('Default — choose from eligible clients')}</option>{#each clients as provider (provider.id)}<option value={provider.id}>{provider.name}</option>{/each}</select></label>
      <div class="actions">
        {#if providers && (providerOffset > 0 || providers.total > providers.limit)}
          <button type="button" disabled={providerLoading || providerOffset === 0} onclick={() => loadProviders(Math.max(0, providerOffset - 25))}>{tr('Previous providers')}</button>
          <button type="button" disabled={providerLoading || providerOffset + providers.limit >= providers.total} onclick={() => loadProviders(providerOffset + 25)}>{tr('Next providers')}</button>
        {/if}
        <button type="button" disabled={providerLoading} onclick={() => { indexerId = 'all'; clientId = ''; knownProviders = []; void loadProviders(); }}>{tr('Reload providers')}</button>
      </div>
      <div class="actions">
        {#if singleSeasonSelected}
          <button disabled={!searchReady || busy} onclick={() => searchGroup('season')}>{tr('Search season')} {singleSeasonSelected.season}</button>
        {/if}
        {#if singleSeriesSelected}
          <button disabled={!searchReady || busy} onclick={() => searchGroup('series')}>{tr('Search series')}</button>
        {/if}
        <button disabled={!searchReady || !selection.size} onclick={searchSelected}>{tr('Search selected (')}{selection.size})</button>
        <button disabled={!searchReady || !page || page.total === 0} onclick={() => { confirmAll = true; }}>Search all</button>
      </div>
    </fieldset>
    {#if confirmAll && page}
      <div role="alertdialog" aria-labelledby="wanted-confirm-title" aria-describedby="wanted-confirm-body" class="confirm" tabindex="-1" {@attach confirmation(() => { confirmAll = false; })}>
        <h3 id="wanted-confirm-title">Search all {listName.toLowerCase()}?</h3>
        <p id="wanted-confirm-body">{tr('Search across this list (')}{page.total} {tr('now), up to')} {MAX_WANTED_SEARCH_TARGETS} {tr('per batch as queue space allows. Never-searched targets come first, then the oldest searches. Active searches and titles that a download already covers are skipped. Run Search all again after this batch finishes to reach deferred targets.')}</p>
        <button class="primary" disabled={!searchReady} onclick={searchAll}>{tr('Confirm search all')}</button>
        <button onclick={() => { confirmAll = false; }}>{tr('Cancel search all')}</button>
      </div>
    {/if}
    {#if searching}<p role="status">{tr('Submitting search request…')}</p>{/if}
    {#if searchError}<p role="alert" class="error">{searchError}</p>{/if}
    {#if uncertain && pending}
      <p role="alert">The search request may have been admitted. Resending the same request reads back its original result instead of searching twice. It stays bound to {pending.domain === 'tv' ? tr('TV') : 'movies'}.</p>
      <button onclick={() => submit(pending!.domain, pending!.body, pending!.rowId)}>{tr('Retry same search request')}</button>
      <button onclick={() => { discarded = pending; pending = null; uncertain = false; searchError = ''; }}>Discard pending request</button>
    {/if}
    {#if receipt}
      <div role="status" class="receipt"><p>{receiptSummary(receipt)}</p><p class="muted">{tr('Request')} {receipt.request_id}</p></div>
      {#if receipt.commands.length}
        <button disabled={statusLoading} onclick={readStatuses}>{tr('Check search status')}</button>
        {#if statusLoading}<p role="status">{tr('Reading search status…')}</p>{/if}
        {#if statusError}<p role="alert" class="error">{statusError}</p>{/if}
        {#if statuses.length}<p>{tr('Status of')} {statuses.length}{receipt.commands.length > statuses.length ? ` of ${receipt.commands.length}` : ''} {tr('searches:')} {Object.entries(statusCounts).map(([status, count]) => `${count} ${status}`).join(', ')}{tr('. Inspect Activity for downloads.')}</p>{/if}
        <ul aria-label={tr('Queued searches')}>
          {#each receipt.commands.slice(statusOffset, statusOffset + statusPageSize) as command (command.command_id)}
            {@const member = statuses.find((row) => row.id === command.command_id)}
            <li>{command.target.media_type} {command.target.id}: {member ? member.status ?? 'history unavailable' : 'status unavailable'}{member?.error_code ? ` (${member.error_code})` : ''}{#if member?.candidate_status} {tr('· Download')} {member.candidate_status}{/if}</li>
          {/each}
        </ul>
        {#if receipt.commands.length > statusPageSize}
          <nav aria-label={tr('Search progress pages')}>
            <button disabled={!statusOffset} onclick={() => statusOffset -= statusPageSize}>{tr('Previous searches')}</button>
            <span>{statusOffset + 1}–{Math.min(statusOffset + statusPageSize, receipt.commands.length)} of {receipt.commands.length}</span>
            <button disabled={statusOffset + statusPageSize >= receipt.commands.length} onclick={() => statusOffset += statusPageSize}>{tr('Next searches')}</button>
          </nav>
        {/if}
      {/if}
    {/if}
  </section>
</section>

<style>
  .wanted { min-width: 0; background: #fff; border: 1px solid #cbd5de; padding: 1.5rem; }
  .bar { display: flex; flex-wrap: wrap; gap: 1rem; justify-content: space-between; }
  .bar nav { display: flex; flex-wrap: wrap; gap: .5rem; }
  .filters { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 9rem), 1fr)); gap: .8rem; align-items: end; max-width: none; }
  .filters button { justify-self: stretch; min-height: 2.75rem; }
  .filters label, .search label { min-width: 0; grid-template-columns: minmax(0, 1fr); }
  select { min-width: 0; }
  .narrow { display: none; }
  .table-scroll { overflow-x: auto; container-type: inline-size; }
  table { border-collapse: collapse; width: 100%; min-width: 44rem; text-align: left; }
  table label { display: grid; place-items: center; min-width: 2.75rem; min-height: 2.75rem; }
  table input[type="checkbox"] { width: 1.15rem; height: 1.15rem; margin: 0; padding: 0; }
  th:first-child, td:first-child:not([colspan]) { padding: 0; width: 1%; }
  th, td { padding: .6rem .5rem; border-bottom: 1px solid #dce3e9; vertical-align: top; }
  th { font-size: .85rem; }
  td small { display: block; }
  .episode-link {
    background: none;
    border: 0;
    padding: 0;
    color: var(--link, #164f95);
    text-decoration: underline;
    text-underline-offset: .15em;
    font: inherit;
    text-align: left;
    cursor: pointer;
    min-height: auto;
  }
  .row-actions { display: flex; flex-wrap: wrap; gap: .4rem; align-items: center; }
  .pack-summary { background: #e8f1fb; border-left: 3px solid #1d5ba8; padding: .45rem .7rem; color: #132842; font-size: .9rem; }
  :global(html[data-theme="dark"]) .pack-summary { background: #1d3550; border-left-color: #8bc4ff; color: #e6f2ff; }
  :global(html[data-theme="dark"]) .episode-link { background: transparent; border-color: transparent; color: var(--link, #a3d1ff); }
  .pagination, .actions { display: flex; flex-wrap: wrap; gap: .6rem; margin: 1rem 0; }
  .search { border-top: 2px solid #245ba8; margin-top: 1.5rem; padding-top: 1rem; overflow-wrap: anywhere; }
  .search fieldset { min-width: 0; margin: 0; }
  .search label + label { margin-top: .8rem; }
  .confirm { border: 2px solid #a12637; padding: 1rem; margin: 1rem 0; background: #fff8f8; }
  .confirm button { margin-right: .6rem; }
  .receipt { background: #eef6ee; padding: .6rem .9rem; border-left: 3px solid #2f7d32; }
  ul { padding-left: 1.25rem; }
  li { overflow-wrap: anywhere; }
  @media (max-width: 800px) { .wanted { padding: 1rem; } }
  @media (max-width: 650px) {
    .bar { gap: .6rem; }
    .bar nav { width: 100%; }
    button { min-height: 2.75rem; }
    .episode-link { min-height: 2.25rem; }
    .bar button, .actions button, .pagination button { flex: 1 1 auto; }
  }
  @container (max-width: 44rem) {
    table, thead, tbody, tr, td, th { display: block; min-width: 0; width: 100%; }
    table { min-width: 0; }
    th:not(:first-child) { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); padding: 0; }
    th:first-child, td:first-child:not([colspan]) { width: 100%; }
    .narrow { display: inline; }
    table label { display: flex; align-items: center; gap: .5rem; padding-inline: .5rem; }
    tbody tr { margin-bottom: .75rem; border: 1px solid #cbd5de; }
    td:first-child:not([colspan]) { background: #edf4fc; }
    td[data-label] { display: grid; grid-template-columns: minmax(0, 35%) minmax(0, 1fr); gap: .25rem; padding: .35rem .5rem; overflow-wrap: anywhere; }
    td[data-label]::before { content: attr(data-label); font-weight: 600; }
    td small.path, td small.held { grid-column: 2; }
  }
</style>
