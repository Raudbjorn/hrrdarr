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
  import { LIBRARY_PAGE_CAPTURE_SIZE } from '../../lib/bulk-runner';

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

  let alive = true;
  let busyAction = $state<'' | 'update' | 'rss' | 'search'>('');
  let stopRequested = $state(false);
  let statusText = $state('');
  let errorText = $state('');
  let confirmDialog: HTMLDialogElement;
  let confirmHeading = $state<HTMLHeadingElement>();
  let searchOpener: HTMLElement | null = null;

  onDestroy(() => {
    alive = false;
  });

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

  async function collectLibraryIds(filtered: boolean): Promise<{ ok: true; ids: number[] } | { ok: false; error: string }> {
    const ids: number[] = [];
    const seen = new Set<number>();
    for (let offset = 0; alive; ) {
      const response = await listLibrary(domain, offset, {
        limit: LIBRARY_PAGE_CAPTURE_SIZE,
        sort: 'title',
        ...(filtered
          ? {
              q: query || undefined,
              preset: preset !== 'all' ? preset : undefined,
              saved_filter: savedFilter?.id,
              filter_revision: savedFilter?.revision,
            }
          : {}),
      });
      if (!response.ok) return response;
      for (const item of response.data.items) {
        if (item.media_type === domain && !seen.has(item.id)) {
          seen.add(item.id);
          ids.push(item.id);
        }
      }
      offset += response.data.items.length;
      if (offset >= response.data.total || !response.data.items.length || offset >= 20_000) break;
    }
    return { ok: true, ids };
  }

  async function handleUpdateAll() {
    if (disabled || busyAction) return;
    busyAction = 'update';
    stopRequested = false;
    statusText = tr('Starting library metadata update…');
    errorText = '';
    try {
      if (canManageProcess()) {
        const key = domain === 'tv' ? 'metadata-tv' : 'metadata-movies';
        const task = await getSystemTask(key);
        if (!alive) return;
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

      const listed = await collectLibraryIds(false);
      if (!alive) return;
      if (!listed.ok) {
        errorText = listed.error;
        statusText = '';
        return;
      }
      if (!listed.ids.length) {
        statusText = domain === 'tv' ? tr('No series to update.') : tr('No movies to update.');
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
          domain === 'tv' ? { media_type: 'tv', series_id: id } : { media_type: 'movies', movie_id: id };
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
    confirmDialog.showModal();
    await tick();
    confirmHeading?.focus();
  }

  async function runSearchFiltered() {
    if (confirmDialog.open) confirmDialog.close();
    if (disabled || busyAction || domain !== 'movies') return;
    busyAction = 'search';
    stopRequested = false;
    statusText = tr('Preparing search for filtered movies…');
    errorText = '';
    try {
      const [listed, providers] = await Promise.all([collectLibraryIds(true), collectAllProviders()]);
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
        const scope = indexerScope(provider, 'movies');
        return provider.enabled && isIndexer(provider) && scope !== null && scope.enable_automatic_search !== false;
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
      let queued = 0;
      const failures: string[] = [];
      let halted = false;
      for (let i = 0; i < listed.ids.length && !halted; i++) {
        if (!alive || stopRequested) break;
        const movieId = listed.ids[i];
        statusText = tr('Queuing search for movie {0} of {1}…', {
          0: String(i + 1),
          1: String(listed.ids.length),
        });
        for (const indexer of indexers) {
          if (!alive || stopRequested) {
            halted = true;
            break;
          }
          const res = await createSearchCommand({
            request_id: crypto.randomUUID(),
            mode: 'automatic',
            target: { media_type: 'movie', id: movieId },
            indexer_id: indexer.id,
            indexer_revision: indexer.revision,
            client_selection: { kind: 'default' },
            priority: 'normal',
          });
          if (!alive) return;
          if (res.ok) {
            queued += 1;
          } else {
            failures.push(`Movie #${movieId} (${indexer.name}): ${res.error}`);
            if (!res.status || res.status >= 500 || res.status === 429) {
              halted = true;
              break;
            }
          }
        }
      }
      statusText = tr('Queued {0} search {1} across {2} {3}.', {
        0: String(queued),
        1: queued === 1 ? tr('command') : tr('commands'),
        2: String(listed.ids.length),
        3: listed.ids.length === 1 ? tr('movie') : tr('movies'),
      });
      if (failures.length) {
        errorText = tr('Some searches could not be queued: {0}', { 0: failures.slice(0, 3).join('; ') });
      }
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
      0: String(totalMatches),
      1: totalMatches === 1 ? tr('movie') : tr('movies'),
    })}
  </p>
  <div class="dialog-actions">
    <button type="button" onclick={() => confirmDialog.close()}>{tr('Cancel')}</button>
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
