<script lang="ts">
  import { untrack, type Snippet } from 'svelte';
  import { useTranslation } from './i18n';
  import { staleWarning } from './queue-refresh';
  import { formatSeconds } from './instant';
  import { formatBytes } from './backup-view';
  import QueueFacts from './QueueFacts.svelte';
  import { importExternal } from './queue-import';
  import {
    controlDownload,
    failurePolicy,
    getQueueSnapshot,
    listQueueClients,
    markQueueFailed,
    processDownloads,
    recoverDownloadFailure,
    removeExternal,
  } from './api';
  import PendingReleases from './PendingReleases.svelte';
  import InteractiveImportModal from './InteractiveImportModal.svelte';
  import SavedViews from './SavedViews.svelte';
  import ActivityIcon from '../features/activity/ActivityIcon.svelte';
  import QueueOptionsModal from '../features/activity/QueueOptionsModal.svelte';
  import QueueFilterModal from '../features/activity/QueueFilterModal.svelte';
  import QueueRowActions from '../features/activity/QueueRowActions.svelte';
  import { importReasons, refusedByProfile } from './release-reasons';
  import { reason, statusLabel } from './download-status';
  import TransferProgress from './TransferProgress.svelte';
  import { savedQueueView, type QueueView } from './saved-views';
  import {
    activeQueueFilterCount,
    classifyQueueStatus,
    defaultQueueActiveFilter,
    hasKnownLibraryTarget,
    isNativeQueueSort,
    loadQueueCustomFilters,
    loadQueueTableOptions,
    matchesQueueRow,
    queueClientProtocol,
    sameQueueSnapshotGeneration,
    saveQueueCustomFilters,
    saveQueueTableOptions,
    sortQueueRows,
    type QueueActiveFilter,
    type QueueCustomFilter,
    type QueueProtocol,
    type QueueTableOptions,
    type UnifiedQueueRow,
    type UnifiedQueueSort,
  } from './queue-options';
  import type { MediaDomain, Provider, QueueObservation, QueueSnapshot, RefreshSchedule } from './api.generated';
  import { hashFor, receiptHash, scanHash } from './routes';
  import { targetLabel } from './target-label';

  const tr = useTranslation();

  type RefreshScope = Pick<QueueSnapshot, 'target' | 'provider_revision'>;
  type Scope = RefreshScope & {
    domain: MediaDomain;
    key: string;
    name: string;
    media: 'TV' | 'Movies';
    protocol: QueueProtocol;
    snapshot?: QueueSnapshot;
    items?: QueueObservation[];
    truncated?: boolean;
    error?: string;
  };

  let {
    schedules,
    providerVersion,
    clientControls,
    disabled,
    onrefresh,
  }: {
    schedules: RefreshSchedule[];
    providerVersion: number;
    clientControls: Snippet<[QueueSnapshot, QueueObservation, string, boolean]>;
    disabled: boolean;
    onrefresh: (scope: RefreshScope) => void | Promise<void>;
  } = $props();

  const MAX_CLIENT_PAGES = 8;
  const MAX_UNIFIED_PAGES_PER_SCOPE = 4;
  const DOMAINS: readonly MediaDomain[] = ['tv', 'movies'];

  let scopes = $state<Scope[]>([]);
  let error = $state('');
  let busy = $state(false);
  let refresh = $state(0);
  let pageOffset = $state(0);
  let directOffset = 0;
  let clientWindowOffset = $state(0);
  let clientTotal = $state(0);
  let clientWindowCount = $state(0);
  let clientWindowSize = $state(32);
  let marking = $state(false);
  let markError = $state('');
  let markNotice = $state('');
  let selected = $state<string[]>([]);
  let paths = $state<Record<string, string>>({});
  let scans = $state<{ name: string; href: string }[]>([]);
  let interactiveImport = $state<{ domain: MediaDomain; folder?: string; downloadId?: string | null; title?: string } | null>(null);

  let tableOptions = $state<QueueTableOptions>(untrack(() => loadQueueTableOptions()));
  let customFilters = $state<QueueCustomFilter[]>(untrack(() => loadQueueCustomFilters()));
  let activeFilter = $state<QueueActiveFilter>(defaultQueueActiveFilter());
  let optionsOpen = $state(false);
  let filterOpen = $state(false);
  let optionsOpener = $state<HTMLButtonElement | null>(null);
  let filterOpener = $state<HTMLButtonElement | null>(null);

  function defaults(): QueueView {
    return { media: '', search: '', sort: 'name', descending: false };
  }
  let view = $state<QueueView>(defaults());
  let sortKey = $state<UnifiedQueueSort>('name');
  let search = $state('');

  const media = $derived(view.media);
  const term = $derived(view.search.toLowerCase());
  const filterCount = $derived(activeQueueFilterCount(activeFilter));
  const cols = $derived(tableOptions.columns);
  const showAnyFacts = $derived(cols.quality || cols.languages || cols.customFormats);

  const keyFor = (scopeKey: string, snapshot: QueueSnapshot, row: QueueObservation) =>
    `${scopeKey}:${snapshot.command_id ?? 'none'}:${row.download.hash}`;

  function applyView(next: QueueView) {
    selected = [];
    paths = {};
    pageOffset = 0;
    directOffset = 0;
    if (next.media !== view.media) clientWindowOffset = 0;
    view = next;
    sortKey = next.sort;
    search = next.search;
  }

  function clearAllFilters() {
    activeFilter = defaultQueueActiveFilter();
    applyView(defaults());
  }

  function toggleHeaderSort(column: UnifiedQueueSort) {
    const nextDescending = sortKey === column ? !view.descending : false;
    pageOffset = 0;
    directOffset = 0;
    selected = [];
    sortKey = column;
    view = {
      ...view,
      sort: isNativeQueueSort(column) ? column : view.sort,
      descending: nextDescending,
      search: search.trim(),
    };
  }

  function movePage(next: number) {
    pageOffset = next;
    if (directSingleScope) {
      directOffset = next;
      refresh++;
    }
  }

  function ariaSortFor(column: UnifiedQueueSort): 'ascending' | 'descending' | 'none' {
    if (sortKey !== column) return 'none';
    return view.descending ? 'descending' : 'ascending';
  }

  $effect(() => {
    const query = search.trim();
    if (query === view.search) return;
    const timer = setTimeout(() => {
      pageOffset = 0;
      directOffset = 0;
      view = { ...view, search: query };
    }, 200);
    return () => clearTimeout(timer);
  });

  type Action = 'remove_delete' | 'remove_keep' | 'import';
  function allowed(snapshot: QueueSnapshot, row: QueueObservation, action: Action) {
    if (!snapshot.command_id || snapshot.target.media_type !== row.download.domain || row.last_control?.status === 'pending') {
      return false;
    }
    if (action !== 'import') return row.client_actions.includes(action);
    return (
      row.download.completed &&
      !row.failed &&
      (!row.processing ||
        row.processing === 'cancelled' ||
        (row.processing === 'blocked' && !row.import_reasons.includes('downloaded_scan_incomplete')))
    );
  }

  async function batch(rows: UnifiedQueueRow[], action: Action, blocklist = false) {
    if (
      marking ||
      disabled ||
      busy ||
      !rows.length ||
      !rows.every(r => allowed(r.snapshot, r.item, action))
    ) {
      return;
    }
    const sources = rows.map(r => (action === 'import' && !r.item.receipt_id ? paths[r.key] : null));
    const names = rows.map((r, i) => r.item.download.name + (sources[i] ? ' — ' + sources[i] : '')).join('\n');
    const effect =
      action === 'import'
        ? 'Import with the configured policy for tracked jobs and copy matching files from the specified paths for untracked jobs?'
        : action === 'remove_delete'
          ? 'Remove these jobs and permanently delete their files? This cannot be undone.'
          : 'Remove these jobs and keep their files?';
    if (!window.confirm(effect + (blocklist ? ' Block these releases from future searches.' : '') + '\n\n' + names)) return;
    marking = true;
    markError = markNotice = '';
    scans = [];
    let accepted = 0;
    const errors: string[] = [];
    try {
      if (action === 'import') {
        const trackedByScope = new Map<string, { snapshot: QueueSnapshot; ids: string[] }>();
        for (const row of rows) {
          if (!row.item.receipt_id) continue;
          const groupKey = `${row.snapshot.target.provider_id}:${row.snapshot.target.media_type}:${row.snapshot.provider_revision}`;
          const existing = trackedByScope.get(groupKey);
          if (existing) existing.ids.push(row.item.receipt_id);
          else trackedByScope.set(groupKey, { snapshot: row.snapshot, ids: [row.item.receipt_id] });
        }
        for (const { snapshot, ids } of trackedByScope.values()) {
          const result = await processDownloads({
            ...snapshot.target,
            provider_revision: snapshot.provider_revision,
            receipt_ids: ids,
          });
          if (result.ok) accepted += ids.length;
          else errors.push('Tracked imports: ' + result.error);
        }
      }
      for (const [i, row] of rows.entries()) {
        const { snapshot, item } = row;
        const { name, hash } = item.download;
        if (action === 'import') {
          if (item.receipt_id) continue;
          const result = await importExternal(snapshot.target.media_type, sources[i]!);
          if (!result.ok) {
            errors.push(name + ': ' + result.error);
            continue;
          }
          scans.push({ name, href: scanHash(snapshot.target.media_type, result.data) });
        } else {
          const input = {
            target: snapshot.target,
            provider_revision: snapshot.provider_revision,
            command_id: snapshot.command_id!,
            action,
          };
          const result = item.receipt_id
            ? await controlDownload(item.receipt_id, { ...input, blocklist })
            : await removeExternal({ ...input, hash });
          if (!result.ok) {
            errors.push(name + ': ' + result.error);
            continue;
          }
        }
        accepted++;
      }
      markNotice = `${accepted} of ${rows.length} requests accepted. Refresh downloads to check the results.`;
      if (errors.length) markError = errors.join(' · ') + ' Check these jobs before trying again.';
      const acted = new Set(rows.map(r => r.key));
      selected = selected.filter(id => !acted.has(id));
      refresh++;
    } finally {
      marking = false;
    }
  }

  async function mark(snapshot: QueueSnapshot, item: QueueObservation) {
    if (marking || !item.can_mark_failed || !item.receipt_id || !item.association || !snapshot.command_id) return;
    marking = true;
    markNotice = markError = '';
    try {
      const { provider_id, media_type } = snapshot.target;
      const policy = await failurePolicy(provider_id, media_type);
      if (!policy.ok) {
        markError = policy.error;
        return;
      }
      if (policy.data.provider_revision !== snapshot.provider_revision) {
        markError = 'The client changed. Refresh downloads before marking a failure.';
        return;
      }
      const actions = [
        policy.data.blocklist ? 'Block this title.' : 'Block only this release from its indexer.',
        policy.data.retry ? 'Request an automatic replacement search.' : 'Do not search. Another release can still be downloaded later.',
      ];
      if (
        !window.confirm(
          `Mark ${item.download.name} (${targetLabel(item.association, item.association_name)}) as failed? This prevents import from this receipt and cannot be undone. ${actions.join(' ')} The client job and files will remain in place.`,
        )
      ) {
        return;
      }
      const result = await markQueueFailed({
        receipt_id: item.receipt_id,
        target: item.association,
        command_id: snapshot.command_id,
        provider_id,
        media_type,
        provider_revision: snapshot.provider_revision,
        policy_revision: policy.data.revision,
        confirm: true,
      });
      if (result.ok) markNotice = 'Download marked failed. Client job and files retained.';
      else markError = result.error + ' Check the refreshed queue and failure history before retrying.';
      refresh++;
    } finally {
      marking = false;
    }
  }

  async function replace(snapshot: QueueSnapshot, item: QueueObservation) {
    if (marking || !item.can_replace || !item.receipt_id || !item.association || !snapshot.command_id) return;
    marking = true;
    markNotice = markError = '';
    try {
      const { provider_id, media_type } = snapshot.target;
      const policy = await failurePolicy(provider_id, media_type);
      if (!policy.ok) {
        markError = policy.error;
        return;
      }
      const result = await recoverDownloadFailure({
        action: 'retry',
        receipt: {
          receipt_id: item.receipt_id,
          target: item.association,
          command_id: snapshot.command_id,
          provider_id,
          media_type,
          provider_revision: snapshot.provider_revision,
          policy_revision: policy.data.revision,
          confirm: true,
        },
      });
      if (result.ok) markNotice = `Searching for a replacement for ${item.download.name}.`;
      else markError = `A replacement search for ${item.download.name} was not confirmed: ${result.error} Check the refreshed failure history before trying again.`;
      refresh++;
    } finally {
      marking = false;
    }
  }

  async function retryImport(snapshot: QueueSnapshot, item: QueueObservation, anyway = false) {
    if (marking || !item.receipt_id) return;
    if (
      anyway &&
      !window.confirm(
        `Import ${item.download.name} although the profile refuses it?\n\n${importReasons(item.import_reasons).join('\n')}\n\nIt replaces an existing file, even a better one.`,
      )
    ) {
      return;
    }
    marking = true;
    markNotice = markError = '';
    const result = await processDownloads({
      ...snapshot.target,
      provider_revision: snapshot.provider_revision,
      receipt_ids: [item.receipt_id],
      import_anyway: anyway,
    });
    if (result.ok) markNotice = `Import of ${item.download.name} queued again.`;
    else markError = `Import of ${item.download.name} was not confirmed as queued: ${result.error}`;
    marking = false;
    refresh++;
  }

  async function refreshAllScopes() {
    if (disabled || busy || marking || !scopes.length) return;
    for (const scope of scopes) {
      await onrefresh(scope);
    }
  }

  const directSingleScope = $derived(
    clientTotal <= 1 &&
    clientWindowOffset === 0 &&
    scopes.length === 1 &&
    tableOptions.pageSize === 25 &&
    isNativeQueueSort(sortKey) &&
    tableOptions.showUnknownSeriesItems &&
    tableOptions.showUnknownMovieItems &&
    filterCount === 0,
  );

  const allUnifiedRows = $derived.by((): UnifiedQueueRow[] => {
    const out: UnifiedQueueRow[] = [];
    for (const scope of scopes) {
      if (media && scope.domain !== media) continue;
      if (!scope.snapshot) continue;
      const items = scope.items ?? scope.snapshot.items;
      for (const item of items) {
        out.push({
          key: keyFor(scope.key, scope.snapshot, item),
          domain: scope.domain,
          mediaLabel: scope.media,
          clientId: scope.target.provider_id,
          clientName: scope.name,
          protocol: scope.protocol,
          snapshot: scope.snapshot,
          item,
        });
      }
    }
    return out;
  });

  const filteredRows = $derived.by(() => {
    if (directSingleScope) return allUnifiedRows;
    const matched = allUnifiedRows.filter(row => matchesQueueRow(row, tableOptions, activeFilter, customFilters, view.search));
    return sortQueueRows(matched, sortKey, view.descending);
  });

  const directSnapshot = $derived(directSingleScope ? scopes[0]?.snapshot ?? null : null);
  const totalCount = $derived(directSnapshot ? directSnapshot.total : filteredRows.length);
  const effectiveOffset = $derived(
    directSnapshot ? directSnapshot.offset : pageOffset >= filteredRows.length ? 0 : pageOffset,
  );
  const pageLimit = $derived(directSnapshot ? directSnapshot.limit : tableOptions.pageSize);
  const visibleRows = $derived(
    directSnapshot ? filteredRows : filteredRows.slice(effectiveOffset, effectiveOffset + pageLimit),
  );
  const anyTruncated = $derived(scopes.some(s => s.truncated));
  const uniqueClients = $derived.by(() => {
    const seen = new Map<string, string>();
    for (const scope of scopes) seen.set(scope.target.provider_id, scope.name);
    return [...seen.entries()].map(([id, name]) => ({ id, name })).sort((a, b) => a.name.localeCompare(b.name));
  });
  const chosenRows = $derived(visibleRows.filter(row => selected.includes(row.key)));
  const selectableVisible = $derived(
    visibleRows.filter(
      row =>
        allowed(row.snapshot, row.item, 'import') ||
        allowed(row.snapshot, row.item, 'remove_keep') ||
        allowed(row.snapshot, row.item, 'remove_delete'),
    ),
  );
  const allVisibleSelected = $derived(
    selectableVisible.length > 0 && selectableVisible.every(row => selected.includes(row.key)),
  );
  const activeCustomFilter = $derived(customFilters.find(f => f.id === activeFilter.customFilterId) ?? null);

  function toggleSelectAll(checked: boolean) {
    if (checked) {
      const next = new Set(selected);
      for (const row of selectableVisible) next.add(row.key);
      selected = [...next];
    } else {
      const drop = new Set(selectableVisible.map(row => row.key));
      selected = selected.filter(id => !drop.has(id));
    }
  }

  $effect(() => {
    const filters = view;
    const query = term;
    const activeSort = sortKey;
    const opts = tableOptions;
    const queueFilter = activeFilter;
    const windowStart = clientWindowOffset;
    refresh;
    providerVersion;
    let stopped = false;
    let reading = false;
    let timer: ReturnType<typeof setTimeout>;

    async function loadClientWindow(
      domainFilter: MediaDomain | undefined,
      startOffset: number,
    ): Promise<
      | { ok: true; items: Provider[]; total: number; windowSize: number }
      | { ok: false; error: string }
    > {
      const collected: Provider[] = [];
      let clientOffset = startOffset;
      let totalClients = 0;
      let pageSize = 4;
      for (let pageIndex = 0; pageIndex < MAX_CLIENT_PAGES; pageIndex++) {
        const res = await listQueueClients(clientOffset, domainFilter);
        if (!res.ok) return res;
        totalClients = res.data.total;
        if (res.data.limit > 0) pageSize = res.data.limit;
        collected.push(...res.data.items);
        if (
          res.data.items.length === 0 ||
          clientOffset + res.data.items.length >= res.data.total ||
          res.data.limit <= 0
        ) {
          break;
        }
        clientOffset += res.data.limit;
      }
      return { ok: true, items: collected, total: totalClients, windowSize: MAX_CLIENT_PAGES * pageSize };
    }

    async function read() {
      if (reading || stopped || document.hidden) return;
      reading = busy = true;
      const clients = await loadClientWindow(filters.media || undefined, windowStart);
      if (stopped) return;
      if (!clients.ok) {
        error = clients.error;
        scopes = [];
        clientTotal = 0;
        clientWindowCount = 0;
      } else {
        if (windowStart > 0 && clients.items.length === 0 && clients.total > 0) {
          clientWindowOffset = 0;
          reading = busy = false;
          return;
        }
        error = '';
        clientTotal = clients.total;
        clientWindowCount = clients.items.length;
        clientWindowSize = clients.windowSize;
        const targets = clients.items.flatMap(client =>
          DOMAINS.filter(domain => (!filters.media || domain === filters.media) && client.settings[domain]).map(
            domain => ({
              client,
              domain,
              key: `${client.id}:${client.revision}:${domain}`,
              protocol: queueClientProtocol(client),
              media: (domain === 'tv' ? 'TV' : 'Movies') as 'TV' | 'Movies',
              target: { provider_id: client.id, media_type: domain },
              provider_revision: client.revision,
            }),
          ),
        );
        const isDirect =
          clients.total <= 1 &&
          windowStart === 0 &&
          targets.length === 1 &&
          opts.pageSize === 25 &&
          isNativeQueueSort(activeSort) &&
          opts.showUnknownSeriesItems &&
          opts.showUnknownMovieItems &&
          activeQueueFilterCount(queueFilter) === 0;
        const backendSort = isNativeQueueSort(activeSort) ? activeSort : 'name';

        const observations = await Promise.all(
          targets.map(async (entry): Promise<Scope> => {
            const base: Scope = {
              domain: entry.domain,
              key: entry.key,
              name: entry.client.name,
              media: entry.media,
              protocol: entry.protocol,
              target: entry.target,
              provider_revision: entry.provider_revision,
            };
            // Direct single-scope paging delegates `q` to the server (which searches name, category,
            // and raw download status). Unified multi-scope retrieval omits `q` on the wire so
            // `matchesQueueRow` can also match derived fields (processing state, failed flag,
            // associated library title, client name, domain, and protocol) without server prefiltering.
            const directQParam =
              entry.client.name.toLowerCase().includes(query) ||
              entry.media.toLowerCase().includes(query) ||
              entry.protocol.includes(query)
                ? undefined
                : filters.search || undefined;

            if (isDirect) {
              const response = await getQueueSnapshot(entry.target, directOffset, {
                q: directQParam,
                sort: backendSort,
                descending: filters.descending,
              });
              if (!response.ok) {
                return response.code === 'queue_snapshot_unavailable' ? base : { ...base, error: response.error };
              }
              const snapshot = response.data;
              if (
                snapshot.provider_revision !== entry.client.revision ||
                snapshot.target.provider_id !== entry.client.id ||
                snapshot.target.media_type !== entry.domain
              ) {
                return { ...base, error: 'The client or scope changed. Refresh downloads for the current settings.' };
              }
              return { ...base, snapshot, items: snapshot.items, truncated: false };
            }

            for (let attempt = 0; attempt < 2; attempt++) {
              const response = await getQueueSnapshot(entry.target, 0, {
                sort: backendSort,
                descending: filters.descending,
              });
              if (stopped) return base;
              if (!response.ok) {
                return response.code === 'queue_snapshot_unavailable' ? base : { ...base, error: response.error };
              }
              const snapshot = response.data;
              if (
                snapshot.provider_revision !== entry.client.revision ||
                snapshot.target.provider_id !== entry.client.id ||
                snapshot.target.media_type !== entry.domain
              ) {
                return { ...base, error: 'The client or scope changed. Refresh downloads for the current settings.' };
              }
              const merged: QueueObservation[] = [...snapshot.items];
              const seenHashes = new Set(snapshot.items.map(row => row.download.hash));
              let generationChanged = false;
              if (snapshot.total > merged.length && snapshot.limit > 0) {
                let nextOffset = snapshot.offset + snapshot.items.length;
                let pageCount = 1;
                while (nextOffset < snapshot.total && pageCount < MAX_UNIFIED_PAGES_PER_SCOPE) {
                  const more = await getQueueSnapshot(entry.target, nextOffset, {
                    sort: backendSort,
                    descending: filters.descending,
                  });
                  if (stopped) return base;
                  if (!more.ok) {
                    return { ...base, error: more.error };
                  }
                  if (!sameQueueSnapshotGeneration(snapshot, more.data)) {
                    generationChanged = true;
                    break;
                  }
                  if (!more.data.items.length) {
                    generationChanged = merged.length < snapshot.total;
                    break;
                  }
                  for (const item of more.data.items) {
                    if (!seenHashes.has(item.download.hash)) {
                      seenHashes.add(item.download.hash);
                      merged.push(item);
                    }
                  }
                  nextOffset += more.data.items.length;
                  pageCount++;
                }
              }
              if (!generationChanged) {
                return { ...base, snapshot, items: merged, truncated: merged.length < snapshot.total };
              }
            }
            return { ...base, error: 'Queue snapshot changed while reading pages. Reload client downloads.' };
          }),
        );
        if (stopped) return;
        // Only a live effect can reset the shared offset when the queue shrinks beneath it.
        if (isDirect && observations[0]?.snapshot && observations[0].snapshot.offset > 0 && !observations[0].snapshot.items.length) {
          directOffset = 0;
          pageOffset = 0;
        }
        const visibleKeys = new Set(
          observations.flatMap(scope =>
            scope.snapshot ? (scope.items ?? scope.snapshot.items).map(row => keyFor(scope.key, scope.snapshot!, row)) : [],
          ),
        );
        selected = selected.filter(id => visibleKeys.has(id));
        for (const id of Object.keys(paths)) if (!visibleKeys.has(id)) delete paths[id];
        scopes = observations;
      }
      reading = busy = false;
      if (!document.hidden) timer = setTimeout(read, 5000);
    }

    function visibility() {
      clearTimeout(timer);
      if (!document.hidden) void read();
    }
    document.addEventListener('visibilitychange', visibility);
    void read();
    return () => {
      stopped = true;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', visibility);
    };
  });
</script>

<section aria-labelledby="queue-title" aria-busy={busy}>
  <header class="queue-header">
    <div>
      <h2 id="queue-title">{tr('Client downloads')}</h2>
      <small>{tr('Unified queue across all enabled download clients and media domains.')}</small>
    </div>
    <div class="queue-header-actions">
      <button
        type="button"
        disabled={disabled || marking}
        onclick={() => { interactiveImport = { domain: media || 'tv', title: tr('Interactive Import') }; }}
      >
        <ActivityIcon name="manual-import" size={14} />
        <span>{tr('Interactive Import')}</span>
      </button>
      <button
        type="button"
        bind:this={filterOpener}
        aria-haspopup="dialog"
        onclick={() => { filterOpen = true; }}
      >
        <ActivityIcon name="filter" size={14} />
        <span>{tr('Filter queue')}{filterCount ? ` (${filterCount})` : ''}</span>
      </button>
      <button
        type="button"
        bind:this={optionsOpener}
        aria-haspopup="dialog"
        onclick={() => { optionsOpen = true; }}
      >
        <ActivityIcon name="sliders" size={14} />
        <span>{tr('Table options')}</span>
      </button>
      {#if scopes.length}
        <button type="button" disabled={disabled || busy || marking} onclick={refreshAllScopes}>
          <ActivityIcon name="refresh" size={14} />
          <span>{tr('Refresh queue')}</span>
        </button>
      {/if}
      <button type="button" disabled={busy} onclick={() => refresh++}>{tr('Reload client downloads')}</button>
    </div>
  </header>

  {#if marking}<p role="status">{tr('Sending the request…')}</p>{/if}
  {#if markError}<p role="alert">{markError}</p>{/if}
  {#if markNotice}<p role="status">{markNotice}</p>{/if}
  {#each scans as scan (scan.href)}<a href={scan.href}>Review scan for {scan.name}</a>{/each}

  <div class="filter-bar" role="search" aria-label={tr('Queue filters')}>
    <label>
      {tr('Queue media')}
      <select
        value={media}
        onchange={event => applyView({ ...view, media: event.currentTarget.value as QueueView['media'], search: search.trim() })}
      >
        <option value="">{tr('TV and movies')}</option>
        <option value="tv">{tr('TV')}</option>
        <option value="movies">{tr('Movies')}</option>
      </select>
    </label>
    <label>
      {tr('Search client downloads')}
      <input type="search" maxlength="120" bind:value={search} placeholder={tr('Title, client, library, protocol…')} />
    </label>
    <label>
      {tr('Sort downloads by')}
      <select
        value={sortKey}
        onchange={event => {
          const next = event.currentTarget.value as UnifiedQueueSort;
          sortKey = next;
          pageOffset = 0;
          directOffset = 0;
          if (isNativeQueueSort(next)) view = { ...view, sort: next, search: search.trim() };
        }}
      >
        <option value="name">{tr('Name')}</option>
        <option value="progress">{tr('Progress')}</option>
        <option value="status">{tr('Client status')}</option>
        <option value="domain">{tr('Domain')}</option>
        <option value="client">{tr('Download client')}</option>
        <option value="protocol">{tr('Protocol')}</option>
        <option value="eta">{tr('Time left')}</option>
        <option value="size">{tr('Size')}</option>
      </select>
    </label>
    <label>
      {tr('Download order')}
      <select
        value={view.descending ? 'desc' : 'asc'}
        onchange={event => {
          pageOffset = 0;
          directOffset = 0;
          view = { ...view, descending: event.currentTarget.value === 'desc', search: search.trim() };
        }}
      >
        <option value="asc">{tr('Ascending')}</option>
        <option value="desc">{tr('Descending')}</option>
      </select>
    </label>
    <button type="button" onclick={clearAllFilters}>{tr('Clear queue filters')}</button>
  </div>

  {#if filterCount > 0 || !tableOptions.showUnknownSeriesItems || !tableOptions.showUnknownMovieItems}
    <div class="active-chips" role="status" aria-label={tr('Active queue filters')}>
      {#if activeFilter.preset !== 'all'}
        <span class="chip">{tr('Preset:')} {activeFilter.preset}</span>
      {/if}
      {#if activeFilter.clientId}
        <span class="chip">{tr('Client:')} {uniqueClients.find(c => c.id === activeFilter.clientId)?.name ?? activeFilter.clientId}</span>
      {/if}
      {#if activeFilter.protocol}
        <span class="chip">{tr('Protocol:')} {activeFilter.protocol}</span>
      {/if}
      {#if activeFilter.status}
        <span class="chip">{tr('Status:')} {activeFilter.status}</span>
      {/if}
      {#if activeCustomFilter}
        <span class="chip">{tr('Custom filter:')} {activeCustomFilter.name}</span>
      {/if}
      {#if !tableOptions.showUnknownSeriesItems}
        <span class="chip">{tr('Unknown series items hidden')}</span>
      {/if}
      {#if !tableOptions.showUnknownMovieItems}
        <span class="chip">{tr('Unknown movie items hidden')}</span>
      {/if}
    </div>
  {/if}

  <SavedViews
    label="Queue"
    scope={`queue.${media || 'all'}`}
    disabled={disabled || marking}
    current={() => ({ ...view, search })}
    decode={raw => savedQueueView(raw, media)}
    apply={applyView}
    reset={() => applyView(defaults())}
  />

  {#if error}
    <p role="alert">{tr('Cannot read enabled clients:')} {tr(error)}</p>
  {:else if !scopes.length}
    {#if busy}
      <p role="status">{tr('Reading client downloads…')}</p>
    {:else}
      <p>{tr('No enabled download clients.')} <a href={hashFor('providers')}>{tr('Configure a client')}</a></p>
    {/if}
  {:else}
    <p class="queue-note">
      {tr('Reload reads saved results. Refresh checks the client and can start enabled imports. Actions depend on client support and transfer state. A download can be removed until its import starts, and again after it is imported or has failed.')}
    </p>

    <div class="client-bar" role="region" aria-label={tr('Download client scopes')}>
      {#each scopes as scope (scope.key)}
        {@const label = `${scope.name} · ${scope.media}`}
        <div class="client-chip">
          <span class="client-meta">
            <ActivityIcon name={scope.protocol} size={14} />
            <strong>{label}</strong>
            {#if scope.snapshot}
              <small>{tr('Observed')} {formatSeconds(scope.snapshot.observed_at)}</small>
            {:else if !scope.error}
              <small>{tr('No observation yet')}</small>
            {/if}
          </span>
          <button
            type="button"
            disabled={disabled || busy || marking}
            aria-label={tr('Refresh {0} downloads for {1}', { 0: scope.media, 1: scope.name })}
            onclick={() => onrefresh(scope)}
          >
            {tr('Refresh')} {scope.media}
          </button>
        </div>
      {/each}
    </div>

    {#each scopes as scope (scope.key)}
      {@const label = `${scope.name} · ${scope.media}`}
      {#if schedules.some(s => s.target.provider_id === scope.target.provider_id && s.target.media_type === scope.domain && !s.enabled && s.error_code === 'provider_changed')}
        <p role="alert">{label}: Automatic refresh stopped because the client settings changed. Review and save the refresh schedule to resume observation.</p>
      {/if}
      {#if scope.error}
        <p role="alert">{label} {tr('unavailable:')} {scope.error}</p>
      {:else if !scope.snapshot}
        <p>{label}{tr(': no successful observation yet.')}</p>
      {:else}
        {@const warning = staleWarning(scope.snapshot)}
        {#if warning}<p role="alert">{label} · {tr(warning)}</p>{/if}
      {/if}
    {/each}

    {#if anyTruncated}
      <p role="status">{tr('Showing up to 100 items per download client scope. Narrow the domain or search filter to inspect more.')}</p>
    {/if}

    {#if visibleRows.length}
      <p role="status">
        {tr('Showing')} {effectiveOffset + 1}–{effectiveOffset + visibleRows.length} of {totalCount} {term ? 'matching ' : ''}{tr('downloads.')}
      </p>
      {#if chosenRows.length}
        <div class="bulk-bar" role="group" aria-label={tr('Selected queue downloads')}>
          <strong>{chosenRows.length} selected</strong>
          <button
            type="button"
            disabled={disabled || busy || marking || !chosenRows.every(r => allowed(r.snapshot, r.item, 'import') && (r.item.receipt_id || paths[r.key]?.trim()))}
            onclick={() => batch(chosenRows, 'import')}
          >
            {tr('Import selected')}
          </button>
          <button
            type="button"
            disabled={disabled || busy || marking || !chosenRows.every(r => allowed(r.snapshot, r.item, 'remove_keep'))}
            onclick={() => batch(chosenRows, 'remove_keep')}
          >
            {tr('Remove selected and keep files')}
          </button>
          <button
            type="button"
            class="destructive"
            disabled={disabled || busy || marking || !chosenRows.every(r => allowed(r.snapshot, r.item, 'remove_delete'))}
            onclick={() => batch(chosenRows, 'remove_delete')}
          >
            {tr('Remove selected and delete files')}
          </button>
          {#if chosenRows.every(r => r.item.receipt_id && !r.item.failed && (!r.item.processing || r.item.processing === 'blocked' || r.item.processing === 'cancelled'))}
            <button
              type="button"
              disabled={disabled || busy || marking || !chosenRows.every(r => allowed(r.snapshot, r.item, 'remove_keep'))}
              onclick={() => batch(chosenRows, 'remove_keep', true)}
            >
              {tr('Remove and blocklist selected (keep files)')}
            </button>
            <button
              type="button"
              class="destructive"
              disabled={disabled || busy || marking || !chosenRows.every(r => allowed(r.snapshot, r.item, 'remove_delete'))}
              onclick={() => batch(chosenRows, 'remove_delete', true)}
            >
              {tr('Remove and blocklist selected (delete files)')}
            </button>
          {/if}
        </div>
      {/if}

      <!-- svelte-ignore a11y_no_noninteractive_tabindex (Wide unified queue table supports keyboard horizontal scrolling.) -->
      <div class="table-scroll" role="region" aria-label={tr('Activity queue table')} tabindex="0">
        <table class="unified-queue" aria-label={tr('Activity queue')}>
          <thead>
            <tr>
              <th scope="col" aria-sort={ariaSortFor('name')}>
                <div class="select-sort-head">
                  <input
                    type="checkbox"
                    aria-label={tr('Select all visible downloads')}
                    checked={allVisibleSelected}
                    disabled={disabled || busy || marking || !selectableVisible.length}
                    onchange={e => toggleSelectAll(e.currentTarget.checked)}
                  />
                  <button type="button" class="sort-btn" onclick={() => toggleHeaderSort('name')}>{tr('Download')}</button>
                </div>
              </th>
              {#if cols.domain}
                <th scope="col" aria-sort={ariaSortFor('domain')}>
                  <button type="button" class="sort-btn" onclick={() => toggleHeaderSort('domain')}>{tr('Domain')}</button>
                </th>
              {/if}
              {#if cols.status}
                <th scope="col" aria-sort={ariaSortFor('status')}>
                  <button type="button" class="sort-btn" onclick={() => toggleHeaderSort('status')}>{tr('Status')}</button>
                </th>
              {/if}
              {#if cols.library}<th scope="col">{tr('Library')}</th>{/if}
              {#if cols.client}
                <th scope="col" aria-sort={ariaSortFor('client')}>
                  <button type="button" class="sort-btn" onclick={() => toggleHeaderSort('client')}>{tr('Download client')}</button>
                </th>
              {/if}
              {#if cols.protocol}
                <th scope="col" aria-sort={ariaSortFor('protocol')}>
                  <button type="button" class="sort-btn" onclick={() => toggleHeaderSort('protocol')}>{tr('Protocol')}</button>
                </th>
              {/if}
              {#if cols.quality}<th scope="col">{tr('Quality')}</th>{/if}
              {#if cols.languages}<th scope="col">{tr('Languages')}</th>{/if}
              {#if cols.customFormats}<th scope="col">{tr('Custom formats')}</th>{/if}
              {#if cols.progress}
                <th scope="col" aria-sort={ariaSortFor('progress')}>
                  <button type="button" class="sort-btn" onclick={() => toggleHeaderSort('progress')}>{tr('Progress')}</button>
                </th>
              {/if}
              {#if cols.size}
                <th scope="col" aria-sort={ariaSortFor('size')}>
                  <button type="button" class="sort-btn" onclick={() => toggleHeaderSort('size')}>{tr('Size')}</button>
                </th>
              {/if}
              {#if cols.actions}<th scope="col">{tr('Client actions')}</th>{/if}
            </tr>
          </thead>
          <tbody>
            {#each visibleRows as row (row.key)}
              {@const item = row.item}
              {@const snapshot = row.snapshot}
              {@const status = classifyQueueStatus(item)}
              {@const diagText = reason(item.download)}
              {@const known = hasKnownLibraryTarget(row)}
              {@const canAct = allowed(snapshot, item, 'import') || allowed(snapshot, item, 'remove_keep') || allowed(snapshot, item, 'remove_delete')}
              <tr data-domain={row.domain} data-protocol={row.protocol} data-status={status.icon}>
                <th scope="row">
                  <label class="row-title-label">
                    <input
                      type="checkbox"
                      disabled={disabled || busy || marking || !canAct}
                      value={row.key}
                      checked={selected.includes(row.key)}
                      onchange={event => {
                        selected = event.currentTarget.checked
                          ? [...selected, row.key]
                          : selected.filter(key => key !== row.key);
                      }}
                    />
                    <span>{item.download.name}</span>
                  </label>
                  <small>{row.mediaLabel} · {item.download.category}</small>
                </th>
                {#if cols.domain}
                  <td><span class={`pill tone-${row.domain === 'tv' ? 'info' : 'neutral'}`}>{row.mediaLabel}</span></td>
                {/if}
                {#if cols.status}
                  <td>
                    <span class={`pill tone-${status.severity}`} title={diagText ?? status.label}>
                      <ActivityIcon name={status.icon} size={14} />
                      <span>{statusLabel(item.download)}</span>
                    </span>
                    {#if status.hasWarning && status.icon !== 'warning' && status.icon !== 'stalled'}
                      <span class="pill tone-warning" title={diagText ?? tr('Warning')}>
                        <ActivityIcon name="warning" size={13} />
                        <span>{tr('Warning')}</span>
                      </span>
                    {/if}
                    {#if diagText}<small>{diagText}</small>{/if}
                  </td>
                {/if}
                {#if cols.library}
                  <td>
                    {#if known && item.receipt_id && item.association}
                      <a href={receiptHash(item.receipt_id)}>
                        {targetLabel(item.association, item.association_name)} · {item.failed ? 'failed' : item.processing ?? 'observed'}
                      </a>
                      {#if item.processing === 'blocked' && !item.failed}
                        {#if item.import_reasons.includes('downloaded_scan_incomplete')}
                          <a href={receiptHash(item.receipt_id)}>{tr('See its files and continue the import')}</a>
                        {:else}
                          <button
                            type="button"
                            disabled={disabled || busy || marking}
                            aria-label={tr('Retry import of {0}', { 0: item.download.name })}
                            onclick={() => retryImport(snapshot, item)}
                          >
                            {tr('Retry import')}
                          </button>
                        {/if}
                        {#if refusedByProfile(item.import_reasons)}
                          <button
                            type="button"
                            disabled={disabled || busy || marking}
                            aria-label={tr('Import anyway: {0}', { 0: item.download.name })}
                            onclick={() => retryImport(snapshot, item, true)}
                          >
                            {tr('Import anyway')}
                          </button>
                        {/if}
                        <ul class="reasons" aria-label={tr('Why {0} is blocked', { 0: item.download.name })}>
                          {#each importReasons(item.import_reasons) as text (text)}<li>{text}</li>{/each}
                        </ul>
                      {/if}
                      {#if item.failed}
                        <small>{tr('This failed download no longer holds its target.')} <a href={hashFor('providers')}>{tr('Failure settings')}</a></small>
                      {/if}
                      {#if item.can_replace}
                        <button
                          type="button"
                          disabled={disabled || busy || marking}
                          aria-label={tr('Search for a replacement for {0}', { 0: item.download.name })}
                          onclick={() => replace(snapshot, item)}
                        >
                          {tr('Search for a replacement')}
                        </button>
                      {/if}
                      {#if item.can_mark_failed}
                        <button type="button" disabled={disabled || busy || marking} onclick={() => mark(snapshot, item)}>
                          {tr('Mark failed')}
                        </button>
                      {/if}
                    {:else}
                      <span class="pill tone-neutral">{tr('Unassociated')}</span>
                    {/if}
                  </td>
                {/if}
                {#if cols.client}
                  <td>{row.clientName}<small>{item.download.category}</small></td>
                {/if}
                {#if cols.protocol}
                  <td>
                    <span class={`pill tone-${row.protocol === 'torrent' ? 'info' : row.protocol === 'usenet' ? 'success' : 'neutral'}`}>
                      <ActivityIcon name={row.protocol} size={14} />
                      <span>{row.protocol === 'torrent' ? tr('Torrent') : row.protocol === 'usenet' ? tr('Usenet') : tr('Unknown')}</span>
                    </span>
                  </td>
                {/if}
                {#if showAnyFacts}
                  <QueueFacts
                    domain={row.domain}
                    title={item.download.name}
                    columns
                    showQuality={cols.quality}
                    showLanguages={cols.languages}
                    showCustomFormats={cols.customFormats}
                  />
                {/if}
                {#if cols.progress}
                  <td><TransferProgress item={item.download} observedAt={snapshot.observed_at} /></td>
                {/if}
                {#if cols.size}
                  <td>
                    {item.download.size_bytes > 0 ? formatBytes(item.download.size_bytes) : tr('Unknown')}
                    {#if item.download.download_bytes_per_second > 0}
                      <small>{formatBytes(item.download.download_bytes_per_second)}/s</small>
                    {/if}
                  </td>
                {/if}
                {#if cols.actions}
                  <td>
                    <QueueRowActions
                      {snapshot}
                      {item}
                      domain={row.domain}
                      clientName={row.clientName}
                      rowId={row.key}
                      localPath={paths[row.key] ?? ''}
                      canImport={allowed(snapshot, item, 'import')}
                      disabled={disabled || busy || marking}
                      {marking}
                      {clientControls}
                      onpathchange={value => { paths[row.key] = value; }}
                      onimport={() => batch([row], 'import')}
                      onmanualimport={() => {
                        interactiveImport = {
                          domain: row.domain,
                          folder: paths[row.key]?.trim() || '',
                          downloadId: item.receipt_id,
                          title: `${tr('Manual Import')} · ${item.download.name}`,
                        };
                      }}
                    />
                  </td>
                {/if}
              </tr>
            {/each}
          </tbody>
        </table>
      </div>

      {#if totalCount > pageLimit || effectiveOffset > 0}
        <div class="pager" role="group" aria-label={tr('Queue pages')}>
          <button
            type="button"
            disabled={busy || effectiveOffset === 0}
            onclick={() => movePage(Math.max(0, effectiveOffset - pageLimit))}
          >
            {tr('Previous observations')}
          </button>
          <span>{tr('Showing')} {effectiveOffset + 1}–{effectiveOffset + visibleRows.length} of {totalCount}</span>
          <button
            type="button"
            disabled={busy || effectiveOffset + pageLimit >= totalCount}
            onclick={() => movePage(effectiveOffset + pageLimit)}
          >
            {tr('Next observations')}
          </button>
        </div>
      {/if}
    {:else if scopes.some(s => s.snapshot)}
      {#if directSnapshot && directSnapshot.total > 0 && !directSnapshot.items.length}
        <p>{tr('Queue changed. Returning to the first page…')}</p>
      {:else if term || filterCount > 0 || !tableOptions.showUnknownSeriesItems || !tableOptions.showUnknownMovieItems}
        <p>{tr('No matching downloads for the active queue filters.')}</p>
      {:else}
        <p>{tr('No downloads observed.')}</p>
      {/if}
    {/if}
    {#if clientTotal > clientWindowCount || clientWindowOffset > 0}
      <div class="pager" role="group" aria-label={tr('Download client pages')}>
        <button
          type="button"
          disabled={busy || clientWindowOffset === 0}
          onclick={() => {
            pageOffset = 0;
            directOffset = 0;
            clientWindowOffset = Math.max(0, clientWindowOffset - clientWindowSize);
          }}
        >
          {tr('Previous queue clients')}
        </button>
        <span>
          {tr('Clients')} {clientWindowCount > 0 ? `${clientWindowOffset + 1}–${clientWindowOffset + clientWindowCount}` : 0} of {clientTotal}
        </span>
        <button
          type="button"
          disabled={busy || clientWindowOffset + clientWindowCount >= clientTotal}
          onclick={() => {
            pageOffset = 0;
            directOffset = 0;
            clientWindowOffset = clientWindowOffset + clientWindowSize;
          }}
        >
          {tr('Next queue clients')}
        </button>
      </div>
    {/if}
  {/if}

  {#if !media || media === 'tv'}<PendingReleases domain="tv" {term} />{/if}
  {#if !media || media === 'movies'}<PendingReleases domain="movies" {term} />{/if}

  {#if interactiveImport}
    <InteractiveImportModal
      domain={interactiveImport.domain}
      allowDomainSwitch={!interactiveImport.downloadId}
      initialFolder={interactiveImport.folder ?? ''}
      downloadId={interactiveImport.downloadId ?? null}
      title={interactiveImport.title ?? ''}
      onclose={() => { interactiveImport = null; }}
      oncomplete={() => { refresh++; }}
    />
  {/if}

  {#if optionsOpen}
    <QueueOptionsModal
      options={tableOptions}
      onsave={next => {
        tableOptions = next;
        pageOffset = 0;
        directOffset = 0;
        saveQueueTableOptions(next);
      }}
      onclose={() => {
        optionsOpen = false;
        optionsOpener?.focus();
      }}
    />
  {/if}

  {#if filterOpen}
    <QueueFilterModal
      filter={activeFilter}
      {customFilters}
      clients={uniqueClients}
      onapply={next => {
        activeFilter = next;
        pageOffset = 0;
        directOffset = 0;
      }}
      onsavecustom={next => {
        customFilters = next;
        saveQueueCustomFilters(next);
      }}
      onclose={() => {
        filterOpen = false;
        filterOpener?.focus();
      }}
    />
  {/if}
</section>

<style>
  section {
    background: var(--panel, #fff);
    border: 1px solid var(--line, #cbd5de);
    padding: clamp(.8rem, 2vw, 1.25rem);
    margin: 1rem 0;
    overflow-wrap: anywhere;
  }
  .queue-header, .queue-header-actions, .filter-bar, .client-bar, .bulk-bar, .pager, .active-chips {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: .6rem;
  }
  .queue-header { justify-content: space-between; align-items: start; }
  .queue-header-actions button { display: inline-flex; align-items: center; gap: .35rem; }
  .filter-bar { margin-top: .85rem; align-items: end; }
  .filter-bar label { flex: 1 1 10rem; min-width: 0; }
  .active-chips { margin-top: .65rem; }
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
  .client-bar { margin: .85rem 0; }
  .client-chip {
    display: flex;
    align-items: center;
    gap: .6rem;
    padding: .45rem .65rem;
    border: 1px solid var(--line, #dce3e9);
    border-radius: .35rem;
  }
  .client-meta { display: inline-flex; flex-wrap: wrap; align-items: center; gap: .35rem; }
  .queue-note { font-size: .92rem; color: var(--muted, #485f72); }
  .bulk-bar, .pager { margin-top: .75rem; justify-content: space-between; }
  .table-scroll { overflow-x: auto; max-width: 100%; margin-top: .65rem; }
  .unified-queue { border-collapse: collapse; width: 100%; text-align: left; }
  .unified-queue th, .unified-queue td {
    padding: .6rem .45rem;
    border-bottom: 1px solid var(--line, #dce3e9);
    vertical-align: top;
  }
  .select-sort-head { display: flex; align-items: center; gap: .4rem; }
  .sort-btn {
    border: 0;
    background: transparent;
    padding: .15rem .25rem;
    font-weight: 700;
    color: inherit;
    text-align: left;
  }
  .row-title-label { display: flex; align-items: start; gap: .45rem; font-weight: 600; cursor: pointer; }
  .row-title-label input { width: auto; margin-top: .2rem; }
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
  .tone-warning { background: #fef3dc; color: #6e4100; border-color: #d9a441; }
  .tone-danger { background: #fdebec; color: #8f1c2b; border-color: #d98791; }
  .tone-neutral { background: #eef2f6; color: #33485a; border-color: #b4c3d0; }
  :global(html[data-theme="dark"]) .tone-info { background: #1c3554; color: #c4e0ff; border-color: #5d97d6; }
  :global(html[data-theme="dark"]) .tone-success { background: #153924; color: #b8f2ca; border-color: #58b67b; }
  :global(html[data-theme="dark"]) .tone-warning { background: #443012; color: #fde3a7; border-color: #d8a346; }
  :global(html[data-theme="dark"]) .tone-danger { background: #4b1d22; color: #ffc8c4; border-color: #e07b82; }
  :global(html[data-theme="dark"]) .tone-neutral { background: #243444; color: #d7e3ee; border-color: #6b8196; }
  h2 { margin: 0; }
  small { display: block; color: var(--muted, #485f72); font-weight: 400; }
  .reasons { margin: .35rem 0 0; padding-left: 1.1rem; font-size: .875rem; }
  .destructive { color: var(--danger, #86232e); border-color: #a12637; }
  a { color: var(--link, #194a8e); text-underline-offset: .15em; }
  [role=alert] { color: var(--danger, #86232e); }
</style>
