<script lang="ts">
  import { tick } from 'svelte';
  import { useTranslation } from './i18n';
  import type {
    EpisodeMonitoringPreset,
    LibraryFilterPreset,
    LibraryItem,
    LibraryLayout,
    LibraryPage,
    LibraryPatch,
    LibrarySavedFilter,
    LibrarySort,
    LibraryUpdate,
    MediaDomain,
  } from './api.generated';
  import { fileBlob, installedFiles, listLibrary } from './api';
  import { booleanField, columns as labels, defaultColumns, extraColumns, sortKeys } from './display';
  import { formatBytes } from './backup-view';
  import LibraryBulkEditor from './LibraryBulkEditor.svelte';
  import LibraryFileActions from './LibraryFileActions.svelte';
  import SelectedSeasons from './SelectedSeasons.svelte';
  import LibraryFilters from '../features/library/LibraryFilters.svelte';
  import PageJumpBar from '../features/library/PageJumpBar.svelte';
  import LibraryOptionsDialog from '../features/library/LibraryOptionsDialog.svelte';
  import LibraryIndexFooter from '../features/library/LibraryIndexFooter.svelte';
  import LibraryOverviewList from '../features/library/LibraryOverviewList.svelte';
  import LibraryToolbar from '../features/library/LibraryToolbar.svelte';
  import EpisodePreset from './EpisodePreset.svelte';
  import { hashFor, libraryHash } from './routes';
  import { captureAllMatches } from './bulk-runner';
  import {
    buildJumpMap,
    effectiveColumns,
    filterPresetsFor,
    libraryItemProgress,
    sortTitleBucket,
    type JumpLetter,
    type LibraryViewOptions,
  } from './library-index-state';

  const tr = useTranslation();

  let {
    domain,
    columns = defaultColumns,
    serverPageSize = 25,
    viewOptions,
    onviewoptions,
    page,
    preset = 'all',
    onpreset,
    savedFilter,
    onfilter,
    onmanualimport,
    loading,
    locked: parentLocked,
    presetLocked,
    ontags,
    onmove,
    onremove,
    onfilewrite,
    onfileschanged,
    selected,
    onload,
    onmonitor,
    onrefresh,
    refreshingTitles,
    bulkProgress = '',
    onstopbulk,
    query = $bindable(),
    sort = $bindable(),
    descending = $bindable(),
    layout = $bindable(),
    filters,
  }: {
    onfilewrite: (busy: boolean) => void;
    onfileschanged: (event: { domain: MediaDomain; owners: number[] }) => void;
    columns?: LibrarySort[];
    serverPageSize?: number;
    viewOptions: LibraryViewOptions;
    onviewoptions: (next: LibraryViewOptions) => void;
    domain: MediaDomain;
    page: LibraryPage | null;
    preset?: LibraryFilterPreset;
    onpreset: (value: LibraryFilterPreset) => void;
    loading: boolean;
    locked: boolean;
    presetLocked: boolean;
    selected: number | undefined;
    onremove: (items: LibraryItem[]) => void;
    onmove: (ids: number[], owners: LibraryItem[]) => void;
    savedFilter: LibrarySavedFilter | null;
    onfilter: (value: LibrarySavedFilter | null) => void;
    onmanualimport: () => void;
    ontags: (ids: number[], owners: LibraryItem[]) => void;
    onrefresh: (ids: number[], owners: LibraryItem[]) => Promise<void>;
    refreshingTitles: boolean;
    bulkProgress?: string;
    onstopbulk?: () => void;
    onload: (offset: number) => void;
    onmonitor: (
      ids: number[],
      patch: LibraryPatch | LibraryUpdate[],
      owners: LibraryItem[],
    ) => Promise<{ ok: boolean; remainingIds?: number[] }>;
    query: string;
    layout: LibraryLayout;
    filters: string[];
    sort: LibrarySort;
    descending: boolean;
  } = $props();

  let listContainer: HTMLElement;
  let optionsDialog = $state<ReturnType<typeof LibraryOptionsDialog>>();
  let footerRefreshNonce = $state(0);

  const activeColumns = $derived(effectiveColumns(domain, columns, viewOptions));
  const extra = $derived(extraColumns(activeColumns));
  function cell(item: LibraryItem, key: LibrarySort) {
    const value = item.columns?.[key];
    if (value == null) return '—';
    if (booleanField(key, domain)) return value === '1' ? 'Yes' : 'No';
    return value;
  }
  const showDetails = $derived(activeColumns.includes('profile') || activeColumns.includes('size'));
  const showFacts = $derived(activeColumns.includes('files') || activeColumns.includes('monitoring'));

  function poster(node: HTMLImageElement, path: string) {
    if (!installedFiles()) { node.src = path; return; }
    const abort = new AbortController();
    let url: string | undefined;
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return;
      observer.disconnect();
      void fileBlob(path, abort.signal).then(file => {
        if (abort.signal.aborted) return;
        if (!file?.type.startsWith('image/')) { node.hidden = true; return; }
        url = URL.createObjectURL(file);
        node.src = url;
      });
    });
    observer.observe(node);
    return {
      destroy() {
        observer.disconnect();
        abort.abort();
        if (url) URL.revokeObjectURL(url);
      },
    };
  }

  let checked = $state<number[]>([]);
  let selectedMap = $state<Record<number, LibraryItem>>({});
  let search = $state('');
  const collection = $derived(tr(domain === 'tv' ? 'Series' : 'Movies'));
  let choosing = $state(false), chooseCancelled = $state(false), chooseProgress = $state('');
  let selectionError = $state(''), selectionVersion = 0;
  let captured = $state.raw<{ scope: string; total: number; items: LibraryItem[]; ids: number[] } | null>(null);
  let lastSignature = $state('');
  const signature = $derived(
    JSON.stringify([domain, query, preset, savedFilter?.id, savedFilter?.revision, sort, descending]),
  );
  function identity(item: LibraryItem) {
    return item?.media_type === domain ? item.id : undefined;
  }
  const complete = $derived.by(() => {
    if (!captured || !page || captured.scope !== signature || captured.total !== page.total) return false;
    return page.items.every((item, i) => identity(item) === captured!.ids[page.offset + i]);
  });
  const owners = $derived.by(() => {
    if (captured) return complete ? captured.items : [];
    const byId = new Map<number, LibraryItem>();
    for (const item of Object.values(selectedMap)) if (item.media_type === domain) byId.set(item.id, item);
    for (const item of page?.items ?? []) byId.set(item.id, item);
    return [...byId.values()];
  });
  const ids = $derived(checked.filter(id => owners.some(item => item.id === id)));
  const pageIds = $derived(new Set((page?.items ?? []).map(item => item.id)));
  const otherPageCount = $derived(ids.filter(id => !pageIds.has(id)).length);
  const jumpOffsets = $derived(
    sort === 'title' && page ? buildJumpMap(page.items, page.letter_offsets, page.offset) : {},
  );
  let activeJumpLetter = $state<JumpLetter | null>(null);
  let pendingJumpLetter = $state<JumpLetter | null>(null);

  function clearSelection() {
    ++selectionVersion;
    checked = [];
    selectedMap = {};
    captured = null;
    epPreset = '';
    selectionError = '';
    chooseProgress = '';
  }
  let reloaded = $state(false);
  function load(offset = 0, paging = false) {
    reloaded = false;
    if (!paging) clearSelection();
    onload(offset);
  }
  $effect(() => {
    const currentSignature = signature;
    if (lastSignature && lastSignature !== currentSignature) {
      clearSelection();
      activeJumpLetter = null;
      pendingJumpLetter = null;
    }
    lastSignature = currentSignature;
  });
  $effect(() => {
    if (page && !captured) {
      const next = { ...selectedMap };
      let changed = false;
      for (const item of page.items) {
        if (item.id in next && next[item.id] !== item) {
          next[item.id] = item;
          changed = true;
        }
      }
      if (changed) selectedMap = next;
    }
  });
  $effect(() => {
    if (captured && !complete && !pending) {
      clearSelection();
      selectionError = 'The matches changed. Select the current titles again.';
    }
  });
  $effect(() => {
    if (!pendingJumpLetter || loading || !page) return;
    const target = pendingJumpLetter;
    pendingJumpLetter = null;
    void focusJumpTarget(target);
  });

  async function focusJumpTarget(letter: JumpLetter) {
    await tick();
    const row = listContainer?.querySelector<HTMLElement>(`[data-jump-letter="${letter}"]`);
    if (!row) return;
    row.scrollIntoView({ block: 'nearest' });
    const link =
      row.querySelector<HTMLAnchorElement>('a.title-link') ??
      row.querySelector<HTMLAnchorElement>('a[href^="#/"]:not([aria-hidden="true"])');
    link?.focus({ preventScroll: true });
  }

  function handleJump(letter: JumpLetter, targetOffset: number) {
    if (!page || loading) return;
    activeJumpLetter = letter;
    const limit = page.limit || serverPageSize || 25;
    const pageStart = Math.floor(targetOffset / limit) * limit;
    if (page.offset === pageStart) {
      void focusJumpTarget(letter);
    } else {
      pendingJumpLetter = letter;
      load(pageStart, true);
    }
  }

  async function selectMatches() {
    if (!page || locked || loading || page.total < 1) return;
    clearSelection();
    const previous = page, scope = signature, version = selectionVersion;
    choosing = true;
    chooseCancelled = false;
    chooseProgress = previous.total > 200 ? `Loading all ${previous.total} matches…` : '';
    const result = await captureAllMatches({
      visible: previous,
      identity,
      isCurrent: () => version === selectionVersion && previous === page && scope === signature,
      isCancelled: () => chooseCancelled,
      onProgress: (loaded, total) => {
        if (total > 200) chooseProgress = `Loading matches (${loaded} of ${total})…`;
      },
      fetchPage: (offset, limit) =>
        listLibrary(domain, offset, {
          q: query,
          preset: preset !== 'all' ? preset : undefined,
          saved_filter: savedFilter?.id,
          filter_revision: savedFilter?.revision,
          sort,
          descending,
          limit,
        }),
    });
    choosing = false;
    chooseProgress = '';
    if (version !== selectionVersion || previous !== page || scope !== signature) return;
    if (!result.ok) {
      if (!result.cancelled) selectionError = result.error;
      return;
    }
    captured = { scope, total: previous.total, items: result.items, ids: result.ids };
    checked = result.ids;
    selectedMap = Object.fromEntries(result.items.map(item => [item.id, item]));
  }

  function selectPage() {
    if (!page || locked || loading) return;
    captured = null;
    selectionError = '';
    const nextMap = { ...selectedMap };
    const nextIds = [...checked];
    for (const item of page.items) {
      nextMap[item.id] = item;
      if (!nextIds.includes(item.id)) nextIds.push(item.id);
    }
    checked = nextIds;
    selectedMap = nextMap;
  }

  function toggle(item: LibraryItem) {
    captured = null;
    if (checked.includes(item.id)) {
      checked = checked.filter(id => id !== item.id);
      const next = { ...selectedMap };
      delete next[item.id];
      selectedMap = next;
    } else {
      checked = [...checked, item.id];
      selectedMap = { ...selectedMap, [item.id]: item };
    }
  }

  let epPreset = $state<EpisodeMonitoringPreset | ''>('');
  let pending = $state(false);
  const locked = $derived(parentLocked || pending || choosing);

  async function monitor(patch: LibraryPatch | LibraryUpdate[]) {
    const targets = Array.isArray(patch) ? patch.map(item => item.id) : ids;
    if (locked || !targets.length || !targets.every(id => ids.includes(id))) return false;
    const savedOwners = new Map(owners.map(item => [item.id, item]));
    pending = true;
    try {
      const outcome = await onmonitor(targets, patch, owners);
      footerRefreshNonce += 1;
      if (outcome.ok) {
        clearSelection();
        return true;
      }
      if (outcome.remainingIds && outcome.remainingIds.length > 0) {
        captured = null;
        const retained = outcome.remainingIds.filter(id => savedOwners.has(id));
        checked = retained;
        selectedMap = Object.fromEntries(retained.map(id => [id, savedOwners.get(id)!]));
      }
      return false;
    } finally {
      pending = false;
    }
  }

  function handleLayoutSwitch(next: LibraryLayout) {
    const previous = layout;
    layout = next;
    if (next === 'overview' && previous !== 'overview') {
      queueMicrotask(() => load(page?.offset ?? 0, true));
    }
  }
</script>

<aside bind:this={listContainer} aria-label="Library collection" aria-busy={loading}>
  <div class="row">
    <h2>{collection}</h2>
    <button disabled={loading} onclick={() => { load(page?.offset ?? 0); reloaded = true; footerRefreshNonce += 1; }}>{tr("Refresh library")}</button>
  </div>
  {#if reloaded && !loading}<p role="status">{tr("Refresh library only reloads the list. To look for files on disk, open a title and scan its folder.")}</p>{/if}

  <LibraryToolbar
    {domain}
    disabled={loading || locked}
    totalMatches={page?.total ?? 0}
    {query}
    {preset}
    {savedFilter}
    {onmanualimport}
    onupdated={() => { footerRefreshNonce += 1; }}
  />

  <div class="row filter-presets-row">
    <label>{tr("Filter preset")}<select
        value={preset}
        disabled={loading || locked}
        onchange={event => {
          clearSelection();
          onpreset(event.currentTarget.value as LibraryFilterPreset);
        }}
      >
        {#each filterPresetsFor(domain) as option (option.value)}
          <option value={option.value}>{tr(option.label)}</option>
        {/each}
      </select></label>
  </div>

  <LibraryFilters
    {domain}
    active={savedFilter}
    disabled={loading || locked}
    onapply={next => { clearSelection(); onfilter(next); }}
  />

  {#if loading}<p role="status">{tr("Loading library…")}</p>{/if}
  {#if bulkProgress}
    <p role="status" aria-live="polite">{bulkProgress}</p>
    {#if onstopbulk}<button type="button" onclick={onstopbulk}>{tr("Stop after current batch")}</button>{/if}
  {/if}

  {#if page && (page.total || query || savedFilter || preset !== 'all')}
    <form class="row" role="search" onsubmit={e => { e.preventDefault(); query = search.trim(); load(); }}>
      <label>{tr("Filter titles")}<input type="search" maxlength="120" bind:value={search} /></label>
      <button disabled={loading}>{tr("Filter")}</button>
      {#if query}<button type="button" onclick={() => { query = search = ''; load(); }}>{tr("Clear filter")}</button>{/if}
    </form>
    <div class="row">
      {#if filters.length}
        <label>{tr("Saved title filter")}<select value={filters.includes(query) ? query : ''} disabled={loading}
          onchange={event => { query = search = event.currentTarget.value; load(); }}>
          <option value="">{tr("All titles")}</option>
          {#each filters as saved}<option value={saved}>{saved}</option>{/each}
        </select></label>
      {/if}
      <a href={hashFor('ui')}>{tr("Manage saved filters")}</a>
    </div>
    <div class="row">
      <label>{tr("Sort by")}<select bind:value={sort} onchange={() => queueMicrotask(() => load())}>{#each sortKeys(domain) as key}<option value={key}>{tr(labels[key])}</option>{/each}</select></label>
      <button aria-pressed={descending} onclick={() => { descending = !descending; load(); }}>{tr("Descending")}</button>
      <div class="actions" role="group" aria-label={tr("Library view")}>
        <button type="button" aria-pressed={layout === 'table'} onclick={() => handleLayoutSwitch('table')}>{tr("Table")}</button>
        <button type="button" aria-pressed={layout === 'posters'} onclick={() => handleLayoutSwitch('posters')}>{tr("Posters")}</button>
        <button type="button" aria-pressed={layout === 'overview'} onclick={() => handleLayoutSwitch('overview')}>{tr("Overview")}</button>
      </div>
      <button type="button" onclick={event => optionsDialog?.open(event.currentTarget)}>{tr("View options")}</button>
    </div>

    {#if sort === 'title' && page.total > 0}
      <PageJumpBar offsets={jumpOffsets} activeLetter={activeJumpLetter} disabled={loading} onjump={handleJump} />
    {/if}

    <p class="muted" aria-live="polite">{page.total} {query || savedFilter || preset !== 'all' ? 'matches' : 'in library'}</p>
    {#if page.items.length}
      <div class="actions">
        <button disabled={locked || loading} onclick={selectPage}>{tr("Select titles on this page")}</button>
        {#if page.total > page.items.length}
          <button disabled={locked || loading} onclick={selectMatches}>{tr("Select all")} {page.total} {tr("matches")}</button>
        {/if}
      </div>
      {#if choosing}
        <p role="status">{chooseProgress || tr("Checking all matches…")}</p>
        <button type="button" disabled={chooseCancelled} onclick={() => { chooseCancelled = true; }}>{tr("Cancel selection")}</button>
      {/if}
      {#if selectionError}<p role="alert">{selectionError}</p>{/if}
    {/if}
    {#if ids.length}
      {@const selectedItems = owners.filter(item => ids.includes(item.id))}
      <div class="actions" role="group" aria-label={tr("Selected titles")}>
        <strong>{ids.length} selected{captured ? ' across all pages' : otherPageCount ? ` (${otherPageCount} on other pages)` : ''}</strong>
        <button disabled={locked || loading} onclick={() => onmove(ids, owners)}>Move selected folders</button>
        {#key `${domain}:${ids.join(',')}`}
          <LibraryFileActions {domain} items={selectedItems} disabled={locked || loading || presetLocked || refreshingTitles}
            onwrite={onfilewrite} onchanged={event => { footerRefreshNonce += 1; onfileschanged(event); }} />
        {/key}
        <button disabled={locked || loading || presetLocked || refreshingTitles} onclick={() => onremove(selectedItems)}>{tr("Remove selected from library")}</button>
        <button disabled={locked || loading || refreshingTitles} onclick={() => { void onrefresh(ids, owners); clearSelection(); }}>{tr("Refresh selected metadata")}</button>
        <button disabled={locked} onclick={() => monitor({ monitored: true })}>{tr("Monitor selected")}</button>
        <button disabled={locked} onclick={() => monitor({ monitored: false })}>{tr("Unmonitor selected")}</button>
        {#if domain === 'tv'}
          <EpisodePreset bind:value={epPreset} disabled={locked} />
          <button disabled={locked || presetLocked || !epPreset} onclick={() => epPreset && monitor({ episode_monitor: epPreset })}>{tr("Apply episode monitoring")}</button>
          {#if presetLocked}<p>{tr("Finish editing or loading the current title before applying a preset.")}</p>{/if}
        {/if}
        <button disabled={locked || loading} onclick={() => ontags(ids, owners)}>{tr("Edit tags for selection")}</button>
        <button disabled={locked} onclick={clearSelection}>{tr("Clear selection")}</button>
        {#key ids.join(',')}
          {#if domain === 'tv'}
            <SelectedSeasons owners={selectedItems}
              disabled={locked || loading || presetLocked || refreshingTitles} apply={monitor} />
          {/if}
          <LibraryBulkEditor {domain} count={ids.length} otherPagesCount={otherPageCount} disabled={locked || loading || presetLocked || refreshingTitles} apply={async patch => { await monitor(patch); }} />
        {/key}
      </div>
    {/if}

    {#snippet checkbox(item: LibraryItem)}
      <input type="checkbox" disabled={locked} value={item.id} checked={checked.includes(item.id)} onchange={() => toggle(item)} aria-label={tr('Select {0}', { 0: item.translated_title ?? item.title })} />
    {/snippet}
    {#snippet title(item: LibraryItem)}
      <span class="name" id={`title-${domain}-${item.id}`}>{item.translated_title ?? item.title}{#if activeColumns.includes('year')}<small>{item.year ?? tr('Year unknown')}</small>{/if}</span>
    {/snippet}
    {#snippet details(item: LibraryItem)}
      <span class="metadata">
        {#if activeColumns.includes('profile')}<span>{item.settings.profile_name ?? tr('No profile')}</span>{/if}
        {#if activeColumns.includes('size')}<small>{item.statistics.size_on_disk === null ? tr('Size unknown') : formatBytes(item.statistics.size_on_disk)}</small>{/if}
      </span>
    {/snippet}
    {#snippet facts(item: LibraryItem)}
      <span class="facts" id={`facts-${domain}-${item.id}`}>{#if activeColumns.includes('files')}{item.statistics.file_count} {item.statistics.file_count === 1 ? 'file' : 'files'}{/if}{#if activeColumns.includes('monitoring')}<small>{item.monitored ? tr('Monitored') : tr('Unmonitored')}</small>{/if}</span>
    {/snippet}

    {#if layout === 'table'}
      <div class="table-scroll">
        <table aria-label={tr(collection)} style:min-width={extra.length ? `${28 + extra.length * 10}rem` : undefined}>
          <thead><tr><th scope="col">{tr("Select")}</th><th scope="col">{tr("Title")}</th>
            {#if showDetails}<th scope="col" class="extra">{activeColumns.includes('profile') ? (activeColumns.includes('size') ? tr('Profile and size') : tr('Profile')) : tr('Size')}</th>{/if}
            {#if showFacts}<th scope="col">{activeColumns.includes('files') ? tr('Files') : tr('Monitoring')}</th>{/if}
            {#each extra as key}<th scope="col">{tr(labels[key])}</th>{/each}</tr></thead>
          <tbody>
            {#each page.items as item (item.id)}
              <tr data-jump-letter={sortTitleBucket(item.translated_title ?? item.title)}>
                <td>{@render checkbox(item)}</td>
                <td><a class="item" href={libraryHash(domain, item.id)} aria-current={selected === item.id ? 'true' : undefined}
                  aria-labelledby={`title-${domain}-${item.id}` + (showFacts ? ` facts-${domain}-${item.id}` : '')}>{@render title(item)}</a></td>
                {#if showDetails}<td class="extra">{@render details(item)}</td>{/if}
                {#if showFacts}<td>{@render facts(item)}</td>{/if}
                {#each extra as key}<td>{cell(item, key)}</td>{/each}
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {:else if layout === 'posters'}
      <ul class="posters poster-size-{viewOptions.posterSize}">
        {#each page.items as item (item.id)}
          {@const progress = libraryItemProgress(item)}
          <li data-jump-letter={sortTitleBucket(item.translated_title ?? item.title)}>
            {@render checkbox(item)}
            <a class="item" href={libraryHash(domain, item.id)} aria-current={selected === item.id ? 'true' : undefined}>
              <span aria-hidden="true" class="cover">
                {(item.translated_title ?? item.title).slice(0, 2).toUpperCase()}
                {#if item.poster?.startsWith('/api/v1/')}
                  {#key item.poster}<img use:poster={item.poster} loading="lazy" alt="" onerror={event => event.currentTarget.setAttribute('hidden', '')} />{/key}
                {/if}
              </span>
              {@render title(item)}
              {#if (viewOptions.showProgress && activeColumns.includes('files')) || (viewOptions.showMonitoring && activeColumns.includes('monitoring'))}
                <span class="facts" id={`facts-${domain}-${item.id}`}>
                  {#if viewOptions.showProgress && activeColumns.includes('files')}{item.statistics.file_count} {item.statistics.file_count === 1 ? 'file' : 'files'}{/if}
                  {#if viewOptions.showMonitoring && activeColumns.includes('monitoring')}<small>{item.monitored ? tr('Monitored') : tr('Unmonitored')}</small>{/if}
                </span>
              {/if}
              {#if (viewOptions.showProfile && activeColumns.includes('profile')) || (viewOptions.showSize && activeColumns.includes('size'))}
                <span class="metadata">
                  {#if viewOptions.showProfile && activeColumns.includes('profile')}<span>{item.settings.profile_name ?? tr('No profile')}</span>{/if}
                  {#if viewOptions.showSize && activeColumns.includes('size')}<small>{item.statistics.size_on_disk === null ? tr('Size unknown') : formatBytes(item.statistics.size_on_disk)}</small>{/if}
                </span>
              {/if}
              {#if viewOptions.showProgress}<small>{progress.label}</small>{/if}
              {#each extra as key}<small>{labels[key]}: {cell(item, key)}</small>{/each}
            </a>
          </li>
        {/each}
      </ul>
    {:else}
      <LibraryOverviewList
        {domain}
        items={page.items}
        {selected}
        {checked}
        {locked}
        options={viewOptions}
        collectionLabel={collection}
        ontoggle={toggle}
      />
    {/if}

    {#if page.total > page.limit}
      <div class="row"><button disabled={loading || !page.offset} onclick={() => load(Math.max(0, page!.offset - page!.limit), true)}>{tr("Previous library page")}</button>
      <button disabled={loading || page.offset + page.limit >= page.total} onclick={() => load(page!.offset + page!.limit, true)}>{tr("Next library page")}</button></div>
    {/if}

    <LibraryIndexFooter
      {domain}
      {page}
      {query}
      {preset}
      {savedFilter}
      refreshNonce={footerRefreshNonce}
    />
  {:else if page && !loading}
    <div class="empty">
      <h3>{tr(domain === 'tv' ? 'No series yet' : 'No movies yet')}</h3>
      <p>{tr("Search the catalog for a title, or match folders you already have.")}</p>
      <div class="actions"><a href={`#/add/${domain}`}>{domain === 'tv' ? tr('Find a series') : tr('Find a movie')}</a><a href={hashFor('import-existing')}>{tr("Import existing folders")}</a></div>
      <h3>{tr("Before the first download")}</h3>
      <ol>
        <li>{tr("Choose a")} {domain === 'tv' ? tr('TV') : 'movie'} {tr("root when adding a title.")}</li>
        <li>{tr("Assign a")} <a href={hashFor('profiles')}>{tr("quality profile")}</a> {tr("that accepts the releases you want.")}</li>
        <li>{tr("Test and enable a matching")} <a href={hashFor('download-clients')}>{tr("download client")}</a> {tr("and")} <a href={hashFor('indexers')}>{tr("indexer")}</a> {tr("with the right category.")}</li>
      </ol>
    </div>
  {/if}

  <LibraryOptionsDialog
    bind:this={optionsDialog}
    {domain}
    {layout}
    serverColumns={columns}
    {serverPageSize}
    options={viewOptions}
    onchange={onviewoptions}
  />
</aside>

<style>
  aside { container-type: inline-size; min-width: 0; padding: 1.25rem; border-inline-end: 1px solid #d7e0e7; }
  h2 { margin: 0; font-size: 1.2rem; }
  a { color: var(--link, #164f95); text-underline-offset: 0.2em; }
  .row { display: flex; flex-wrap: wrap; align-items: end; gap: 0.65rem; max-width: none; }
  .row:first-child { align-items: center; justify-content: space-between; }
  .row label { flex: 1 1 9rem; min-width: 0; }
  .filter-presets-row { margin-block: 0.5rem; }
  .actions { align-items: center; }
  button { font-size: 0.9rem; }
  input[type=checkbox] { width: 1.25rem; height: 1.25rem; padding: 0; }
  .table-scroll { overflow-x: auto; }
  table { width: 100%; table-layout: fixed; border-collapse: collapse; margin-top: 1rem; overflow-wrap: anywhere; }
  th, td { text-align: start; padding-block: 0.25rem; }
  th:first-child, td:first-child { width: 3.5rem; text-align: center; }
  th:last-child, td:last-child { width: min(35%, 8rem); text-align: end; }
  td { border-top: 1px solid #d7e0e7; }
  .item { display: block; width: 100%; border-radius: 5px; text-decoration: none; font-size: 1rem; padding: 0.65rem; }
  .item:hover { background: #e7eef7; }
  .item:hover .name { text-decoration: underline; }
  .item[aria-current] { background: #e0ebfb; color: #173f79; }
  .name { font-weight: 650; overflow-wrap: anywhere; }
  .facts { font-size: 0.9rem; }
  small { display: block; color: var(--muted, #4b6173); font-weight: 400; }
  .metadata { overflow-wrap: anywhere; font-size: 0.9rem; }
  @container(max-width: 36rem) { .extra { display: none; } }
  .posters { list-style: none; padding: 0; display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 9rem), 1fr)); gap: 0.75rem; }
  .posters.poster-size-small { grid-template-columns: repeat(auto-fill, minmax(min(100%, 7rem), 1fr)); }
  .posters.poster-size-large { grid-template-columns: repeat(auto-fill, minmax(min(100%, 12.5rem), 1fr)); }
  .posters li { position: relative; min-width: 0; }
  .posters input { position: absolute; top: 1rem; left: 1rem; z-index: 1; }
  .posters .item { display: flex; flex-direction: column; align-items: start; gap: 0.6rem; }
  .cover { position: relative; display: grid; place-items: center; aspect-ratio: 2/3; width: 100%; background: #e4edf5; color: #275475; font-size: 2.25rem; font-weight: 650; }
  img { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: cover; }
  .empty { max-width: 54ch; margin: 2rem auto; }
  .empty ol { padding-inline-start: 1.25rem; }
  .empty li { margin-block: 0.45rem; }
  @container(max-width: 24rem) { .row button { font-size: 0.83rem; } }
  @media(max-width: 800px) { aside { padding: 1rem; border-inline-end: none; border-bottom: 1px solid #d7e0e7; } }
</style>
