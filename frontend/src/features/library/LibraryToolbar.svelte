<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type {
    LibraryFilterPreset,
    LibrarySavedFilter,
    MediaDomain,
    MetadataRefreshTarget,
    Provider,
  } from '../../lib/api.generated';
  import {
    canManageProcess,
    createMetadataCommand,
    createRssCommand,
    createSearchCommand,
    getSystemTask,
    listLibrary,
    listProviders,
    runSystemTask,
  } from '../../lib/api';
  import { indexerScope, isIndexer } from '../../lib/provider-draft';
  import { runAllRss } from '../../lib/rss-all';
  import { LIBRARY_MAX_CAPTURE_ITEMS, LIBRARY_PAGE_CAPTURE_SIZE } from '../../lib/bulk-runner';

  const tr = useTranslation();

  let {
    domain,
    disabled,
    totalMatches,
    query,
    preset,
    savedFilter,
    onmanualimport,
    onupdated = () => {},
  }: {
    domain: MediaDomain;
    disabled: boolean;
    totalMatches: number;
    query: string;
    preset: LibraryFilterPreset;
    savedFilter: LibrarySavedFilter | null;
    onmanualimport: () => void;
    onupdated?: () => void;
  } = $props();

  type FilterScope = {
    domain: MediaDomain;
    query: string;
    preset: LibraryFilterPreset;
    savedFilter: LibrarySavedFilter | null;
    totalMatches: number;
  };

  type SearchPair = {
    movieId: number;
    indexerId: string;
    indexerName: string;
    indexerRevision: number;
    requestId: string;
    state: 'pending' | 'accepted' | 'failed' | 'uncertain';
    error?: string;
  };

  type SearchPlan = {
    scopeKey: string;
    totalMovies: number;
    pairs: SearchPair[];
  };

  let alive = true;
  let busyAction = $state<'' | 'update' | 'rss' | 'search'>('');
  let stopRequested = $state(false);
  let statusText = $state('');
  let errorText = $state('');
  let confirmedScope = $state<FilterScope | null>(null);
  let searchPlan = $state<SearchPlan | null>(null);
  let confirmDialog: HTMLDialogElement;
  let confirmHeading = $state<HTMLHeadingElement>();
  let searchOpener: HTMLElement | null = null;

  const currentScopeKey = $derived(
    JSON.stringify([domain, query, preset, savedFilter?.id ?? null, savedFilter?.revision ?? null]),
  );

  const resumableSearchCount = $derived(
    searchPlan && searchPlan.scopeKey === currentScopeKey
      ? searchPlan.pairs.filter(pair => pair.state === 'pending' || pair.state === 'failed').length
      : 0,
  );

  const uncertainSearchCount = $derived(
    searchPlan && searchPlan.scopeKey === currentScopeKey
      ? searchPlan.pairs.filter(pair => pair.state === 'uncertain').length
      : 0,
  );

  $effect(() => {
    const key = currentScopeKey;
    if (searchPlan && searchPlan.scopeKey !== key) {
      searchPlan = null;
    }
  });

  onDestroy(() => {
    alive = false;
  });

  function snapshotScope(): FilterScope {
    return {
      domain,
      query,
      preset,
      savedFilter: savedFilter ? { ...savedFilter } : null,
      totalMatches,
    };
  }

  async function collectAllProviders(): Promise<{ ok: true; items: Provider[] } | { ok: false; error: string }> {
    const items: Provider[] = [];
    for (let offset = 0; alive; ) {
      const response = await listProviders(offset);
      if (!response.ok) return response;
      items.push(...response.data.items);
      offset += response.data.limit;
      if (offset >= response.data.total || !response.data.limit || offset > 10_000) break;
    }
    return { ok: true, items };
  }

  async function collectLibraryIds(
    scope: FilterScope,
    filtered: boolean,
  ): Promise<{ ok: true; ids: number[]; total: number } | { ok: false; error: string }> {
    const ids: number[] = [];
    const seen = new Set<number>();
    let expectedTotal: number | null = null;
    for (let offset = 0; alive; ) {
      if (stopRequested) {
        return { ok: false, error: tr('Operation stopped before queuing commands.') };
      }
      const response = await listLibrary(scope.domain, offset, {
        limit: LIBRARY_PAGE_CAPTURE_SIZE,
        sort: 'title',
        ...(filtered
          ? {
              q: scope.query || undefined,
              preset: scope.preset !== 'all' ? scope.preset : undefined,
              saved_filter: scope.savedFilter?.id,
              filter_revision: scope.savedFilter?.revision,
            }
          : {}),
      });
      if (!response.ok) return response;
      const pageTotal = response.data.total;
      if (expectedTotal === null) {
        expectedTotal = pageTotal;
        if (expectedTotal > LIBRARY_MAX_CAPTURE_ITEMS) {
          return {
            ok: false,
            error: tr(
              'Too many matching titles ({0}) for one toolbar run (limit {1}). Narrow the filter and try again.',
              {
                0: expectedTotal.toLocaleString('en'),
                1: LIBRARY_MAX_CAPTURE_ITEMS.toLocaleString('en'),
              },
            ),
          };
        }
      } else if (pageTotal !== expectedTotal) {
        return {
          ok: false,
          error: tr('The matching library changed while collecting titles. Refresh and try again.'),
        };
      }
      if (response.data.offset !== offset) {
        return {
          ok: false,
          error: tr('The library page offset did not match the requested range. Refresh and try again.'),
        };
      }
      for (const item of response.data.items) {
        if (item.media_type === scope.domain && !seen.has(item.id)) {
          seen.add(item.id);
          ids.push(item.id);
        }
      }
      offset += response.data.items.length;
      if (offset >= expectedTotal) break;
      if (!response.data.items.length) {
        return {
          ok: false,
          error: tr('Could only capture {0} of {1} matching titles. Refresh and try again.', {
            0: String(ids.length),
            1: String(expectedTotal),
          }),
        };
      }
    }
    if (!alive) {
      return { ok: false, error: tr('Operation cancelled.') };
    }
    const serverTotal = expectedTotal ?? 0;
    if (ids.length !== serverTotal) {
      return {
        ok: false,
        error: tr('Captured {0} of {1} matching titles. Refresh and try again.', {
          0: String(ids.length),
          1: String(serverTotal),
        }),
      };
    }
    return { ok: true, ids, total: serverTotal };
  }

  async function handleUpdateAll() {
    if (disabled || busyAction) return;
    const scope = snapshotScope();
    busyAction = 'update';
    stopRequested = false;
    statusText = tr('Starting library metadata update…');
    errorText = '';
    try {
      if (canManageProcess()) {
        const key = scope.domain === 'tv' ? 'metadata-tv' : 'metadata-movies';
        const task = await getSystemTask(key);
        if (!alive) return;
        if (stopRequested) {
          statusText = tr('Library metadata update stopped.');
          return;
        }
        if (task.ok && task.data.can_run) {
          const started = await runSystemTask(task.data);
          if (!alive) return;
          if (started.ok) {
            statusText = tr('Library refresh pass queued ({0}).', { 0: started.data.id });
            onupdated();
            return;
          }
          if (started.status === 409) {
            statusText = tr('A library refresh pass is already running.');
            return;
          }
        }
      }

      if (stopRequested) {
        statusText = tr('Library metadata update stopped.');
        return;
      }
      const listed = await collectLibraryIds(scope, false);
      if (!alive) return;
      if (!listed.ok) {
        errorText = listed.error;
        statusText = '';
        return;
      }
      if (!listed.ids.length) {
        statusText = scope.domain === 'tv' ? tr('No series to update.') : tr('No movies to update.');
        return;
      }
      let accepted = 0;
      const failures: string[] = [];
      for (let i = 0; i < listed.ids.length; i++) {
        if (!alive || stopRequested) break;
        const id = listed.ids[i];
        statusText = tr('Requesting metadata update ({0} of {1})…', {
          0: String(i + 1),
          1: String(listed.ids.length),
        });
        const target: MetadataRefreshTarget =
          scope.domain === 'tv' ? { media_type: 'tv', series_id: id } : { media_type: 'movies', movie_id: id };
        const res = await createMetadataCommand({ target, priority: 'normal' });
        if (!alive) return;
        if (res.ok) {
          accepted += 1;
        } else {
          failures.push(`#${id}: ${res.error}`);
          if (!res.status || res.status >= 500 || res.status === 429) break;
        }
      }
      statusText = tr('{0} of {1} metadata refresh requests queued.', {
        0: String(accepted),
        1: String(listed.ids.length),
      });
      if (failures.length) {
        errorText = tr('Some updates failed: {0}', { 0: failures.slice(0, 3).join('; ') });
      }
      onupdated();
    } finally {
      if (alive) busyAction = '';
    }
  }

  async function handleRssSync() {
    if (disabled || busyAction) return;
    busyAction = 'rss';
    statusText = tr('Running RSS sync for enabled indexers…');
    errorText = '';
    try {
      const result = await runAllRss(domain, listProviders, createRssCommand, () => alive);
      if (!alive) return;
      errorText = result.error;
      statusText = result.accepted
        ? tr('RSS sync queued for {0} {1}.', {
            0: String(result.accepted),
            1: result.accepted === 1 ? tr('indexer') : tr('indexers'),
          })
        : result.error
          ? ''
          : tr('No indexers have RSS enabled for this library.');
    } finally {
      if (alive) busyAction = '';
    }
  }

  async function openSearchFiltered(event: MouseEvent) {
    if (disabled || busyAction || domain !== 'movies' || totalMatches === 0) return;
    searchOpener = event.currentTarget instanceof HTMLElement ? event.currentTarget : null;
    confirmedScope = snapshotScope();
    confirmDialog.showModal();
    await tick();
    confirmHeading?.focus();
  }

  async function executeSearchPlan(plan: SearchPlan) {
    let halted = false;
    const failures: string[] = [];
    const actionable = plan.pairs.filter(pair => pair.state === 'pending' || pair.state === 'failed');
    for (let i = 0; i < actionable.length && !halted; i++) {
      if (!alive || stopRequested) break;
      const pair = actionable[i];
      statusText = tr('Queuing search {0} of {1}…', {
        0: String(i + 1),
        1: String(actionable.length),
      });
      const res = await createSearchCommand({
        request_id: pair.requestId,
        mode: 'automatic',
        target: { media_type: 'movie', id: pair.movieId },
        indexer_id: pair.indexerId,
        indexer_revision: pair.indexerRevision,
        client_selection: { kind: 'default' },
        priority: 'normal',
      });
      if (!alive) return;
      if (res.ok) {
        pair.state = 'accepted';
        pair.error = undefined;
      } else {
        const uncertain = !res.status || res.status >= 500;
        pair.state = uncertain ? 'uncertain' : 'failed';
        pair.error = res.error;
        failures.push(`Movie #${pair.movieId} (${pair.indexerName}): ${res.error}`);
        if (uncertain || res.status === 429) {
          halted = true;
          break;
        }
      }
    }

    const acceptedPairs = plan.pairs.filter(p => p.state === 'accepted');
    const acceptedMovies = new Set(acceptedPairs.map(p => p.movieId));
    const remainingMovies = new Set(
      plan.pairs
        .filter(p => p.state !== 'accepted' && !acceptedMovies.has(p.movieId))
        .map(p => p.movieId),
    );
    const uncertainPairs = plan.pairs.filter(p => p.state === 'uncertain');
    const remainingPairs = plan.pairs.filter(p => p.state === 'pending' || p.state === 'failed');

    if (remainingMovies.size > 0 || remainingPairs.length > 0 || uncertainPairs.length > 0) {
      statusText = tr('Queued {0} search {1} across {2} of {3} {4} ({5} not submitted).', {
        0: String(acceptedPairs.length),
        1: acceptedPairs.length === 1 ? tr('command') : tr('commands'),
        2: String(acceptedMovies.size),
        3: String(plan.totalMovies),
        4: plan.totalMovies === 1 ? tr('movie') : tr('movies'),
        5: String(remainingMovies.size),
      });
      searchPlan = { ...plan, pairs: [...plan.pairs] };
    } else {
      statusText = tr('Queued {0} search {1} across {2} {3}.', {
        0: String(acceptedPairs.length),
        1: acceptedPairs.length === 1 ? tr('command') : tr('commands'),
        2: String(acceptedMovies.size),
        3: acceptedMovies.size === 1 ? tr('movie') : tr('movies'),
      });
      searchPlan = null;
    }

    if (uncertainPairs.length > 0) {
      errorText = tr(
        'Stopped because {0} had an unknown submission outcome: {1}. Check Activity before resuming remaining searches.',
        {
          0: `Movie #${uncertainPairs[0].movieId} (${uncertainPairs[0].indexerName})`,
          1: uncertainPairs[0].error ?? tr('unknown error'),
        },
      );
    } else if (failures.length) {
      errorText = tr('Some searches could not be queued: {0}', { 0: failures.slice(0, 3).join('; ') });
    }
  }

  async function runSearchFiltered() {
    if (confirmDialog.open) confirmDialog.close();
    const scope = confirmedScope;
    confirmedScope = null;
    if (disabled || busyAction || !scope || scope.domain !== 'movies') return;
    busyAction = 'search';
    stopRequested = false;
    statusText = tr('Preparing search for filtered movies…');
    errorText = '';
    try {
      const [listed, providers] = await Promise.all([collectLibraryIds(scope, true), collectAllProviders()]);
      if (!alive) return;
      if (!listed.ok) {
        errorText = listed.error;
        statusText = '';
        return;
      }
      if (!providers.ok) {
        errorText = providers.error;
        statusText = '';
        return;
      }
      const indexers = providers.items.filter(provider => {
        const idxScope = indexerScope(provider, 'movies');
        return provider.enabled && isIndexer(provider) && idxScope !== null && idxScope.enable_automatic_search !== false;
      });
      if (!indexers.length) {
        errorText = tr('No enabled movie indexers support automatic search.');
        statusText = '';
        return;
      }
      if (!listed.ids.length) {
        statusText = tr('No filtered movies to search.');
        return;
      }
      const scopeKey = JSON.stringify([
        scope.domain,
        scope.query,
        scope.preset,
        scope.savedFilter?.id ?? null,
        scope.savedFilter?.revision ?? null,
      ]);
      const pairs: SearchPair[] = [];
      for (const movieId of listed.ids) {
        for (const indexer of indexers) {
          pairs.push({
            movieId,
            indexerId: indexer.id,
            indexerName: indexer.name,
            indexerRevision: indexer.revision,
            requestId: crypto.randomUUID(),
            state: 'pending',
          });
        }
      }
      const plan: SearchPlan = { scopeKey, totalMovies: listed.ids.length, pairs };
      searchPlan = plan;
      await executeSearchPlan(plan);
    } finally {
      if (alive) busyAction = '';
    }
  }

  async function resumeSearchFiltered() {
    if (disabled || busyAction || !searchPlan || searchPlan.scopeKey !== currentScopeKey) return;
    busyAction = 'search';
    stopRequested = false;
    errorText = '';
    try {
      await executeSearchPlan(searchPlan);
    } finally {
      if (alive) busyAction = '';
    }
  }
</script>

<div class="library-toolbar" role="toolbar" aria-label={tr('Library actions')}>
  <button type="button" disabled={disabled || !!busyAction} onclick={handleUpdateAll}>
    {tr('Update All')}
  </button>
  <button type="button" disabled={disabled || !!busyAction} onclick={handleRssSync}>
    {tr('RSS Sync')}
  </button>
  <button type="button" disabled={disabled || !!busyAction} onclick={onmanualimport}>
    {tr('Manual Import')}
  </button>
  {#if domain === 'movies'}
    <button
      type="button"
      disabled={disabled || !!busyAction || totalMatches === 0}
      onclick={openSearchFiltered}
    >
      {tr('Search Filtered')}
    </button>
    {#if resumableSearchCount > 0 && !busyAction}
      <button type="button" disabled={disabled || uncertainSearchCount > 0} onclick={resumeSearchFiltered}>
        {tr('Resume remaining search ({0})', { 0: String(resumableSearchCount) })}
      </button>
    {/if}
  {/if}
  {#if busyAction === 'update' || busyAction === 'search'}
    <button type="button" disabled={stopRequested} onclick={() => { stopRequested = true; }}>
      {tr('Stop')}
    </button>
  {/if}
</div>

{#if statusText}
  <p class="toolbar-status" role="status" aria-live="polite">{statusText}</p>
{/if}
{#if errorText}
  <p class="toolbar-error" role="alert">{errorText}</p>
{/if}

<dialog
  bind:this={confirmDialog}
  aria-labelledby="search-filtered-heading"
  onclose={() => { searchOpener?.focus(); searchOpener = null; }}
>
  <h2 id="search-filtered-heading" tabindex="-1" bind:this={confirmHeading}>
    {tr('Search Filtered Movies')}
  </h2>
  <p>
    {tr('Queue automatic searches for all {0} filtered {1} across enabled movie indexers?', {
      0: String(confirmedScope?.totalMatches ?? totalMatches),
      1: (confirmedScope?.totalMatches ?? totalMatches) === 1 ? tr('movie') : tr('movies'),
    })}
  </p>
  <div class="dialog-actions">
    <button type="button" onclick={() => { confirmedScope = null; confirmDialog.close(); }}>{tr('Cancel')}</button>
    <button type="button" class="primary" onclick={runSearchFiltered}>{tr('Start Search')}</button>
  </div>
</dialog>

<style>
  .library-toolbar {
    display: flex;
    flex-wrap: wrap;
    gap: 0.45rem;
    margin-block: 0.65rem;
  }
  .toolbar-status,
  .toolbar-error {
    margin: 0.35rem 0;
    font-size: 0.88rem;
  }
  dialog {
    width: min(30rem, 92vw);
    padding: 1.25rem;
    border: 1px solid #cbd5de;
    border-radius: 0.5rem;
    background: #fff;
    color: #243746;
  }
  dialog::backdrop {
    background: rgba(16, 35, 53, 0.55);
  }
  .dialog-actions {
    display: flex;
    justify-content: flex-end;
    gap: 0.6rem;
    margin-top: 1rem;
  }
  :global(html[data-theme='dark']) dialog {
    background: #192632;
    color: #e6eef5;
    border-color: #495d6f;
  }
</style>
