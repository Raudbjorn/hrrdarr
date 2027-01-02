<script lang="ts">
  import { untrack } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { Episode, LibraryItem, MediaDomain } from '../../lib/api.generated';
  import { listSeasonEpisodes } from '../../lib/api';
  import { episodeAirDate, type calendarClock } from '../../lib/calendar-view';
  import { scrollable } from '../../lib/scrollable';
  import { buildSeasonGroups, fetchAdaptiveEpisodePage, type SeasonGroup } from '../../lib/series-seasons';
  import ReleaseSearchPanel from '../../lib/ReleaseSearchPanel.svelte';

  const tr = useTranslation();

  export type SeasonSearchGroupState = {
    ready: boolean;
    busy: boolean;
    hasPending: boolean;
    activeSeasons: number[];
    activeSeries: boolean;
  };

  let {
    series,
    episodes,
    episodeTotal,
    episodeDescending,
    selectedEpisodes = $bindable<number[]>([]),
    selectedImportEpisodeId,
    clock,
    libraryLocked,
    settingsDirty,
    fileDirty,
    seasonDirty,
    detailLoading,
    manualWriteBusy,
    searchGroupState,
    onToggleDescending,
    onToggleSeasonMonitor,
    onAutoSearchSeason,
    onLoadMoreSeason,
    onMonitorEpisode,
    onMonitorSelectedEpisodes,
    onOpenEpisodeDialog,
    onOpenEpisodeSearch,
    onOpenEpisodeImport,
    onOpenDelaySettings,
  }: {
    series: LibraryItem;
    episodes: Episode[];
    episodeTotal: number;
    episodeDescending: boolean;
    selectedEpisodes: number[];
    selectedImportEpisodeId: number | null;
    clock?: ReturnType<typeof calendarClock>;
    libraryLocked: boolean;
    settingsDirty: boolean;
    fileDirty: boolean;
    seasonDirty: boolean;
    detailLoading: boolean;
    manualWriteBusy: boolean;
    searchGroupState: SeasonSearchGroupState;
    onToggleDescending: () => void;
    onToggleSeasonMonitor: (seasonNumber: number, monitored: boolean) => void;
    onAutoSearchSeason: (seasonNumber: number) => void;
    onLoadMoreSeason: (seasonNumber: number) => Promise<void>;
    onMonitorEpisode: (episode: Episode) => void;
    onMonitorSelectedEpisodes: (monitored: boolean) => void;
    onOpenEpisodeDialog: (episodeId: number, mode?: 'automatic') => void;
    onOpenEpisodeSearch: (episodeId: number) => void;
    onOpenEpisodeImport: (episodeId: number) => void;
    onOpenDelaySettings: (domain: MediaDomain) => void;
  } = $props();

  const seasonGroups = $derived(buildSeasonGroups(series.seasons, episodes, episodeDescending));
  const seriesId = $derived(series.id);
  let lastSeriesId: number | null = null;
  let openSeasons = $state<Record<number, boolean>>({});
  let interactiveSeason = $state<number | null>(null);
  let interactiveLoading = $state<number | null>(null);
  let interactiveEpisodeBySeason = $state<Record<number, number | null>>({});
  let interactiveErrorBySeason = $state<Record<number, string>>({});
  let loadingMoreSeason = $state<number | null>(null);
  let interactiveToken = 0;

  $effect(() => {
    const id = seriesId;
    if (id === lastSeriesId) return;
    lastSeriesId = id;
    untrack(() => {
      openSeasons = {};
      interactiveSeason = null;
      interactiveLoading = null;
      interactiveEpisodeBySeason = {};
      interactiveErrorBySeason = {};
      loadingMoreSeason = null;
      ++interactiveToken;
    });
  });

  function setAllSeasonsOpen(open: boolean) {
    const next: Record<number, boolean> = {};
    for (const group of seasonGroups) next[group.number] = open;
    openSeasons = next;
  }

  function autoSearchDisabled(group: SeasonGroup): boolean {
    return (
      !searchGroupState.ready ||
      searchGroupState.busy ||
      searchGroupState.hasPending ||
      !series.monitored ||
      !group.monitored ||
      searchGroupState.activeSeries ||
      searchGroupState.activeSeasons.includes(group.number) ||
      libraryLocked ||
      settingsDirty ||
      fileDirty ||
      seasonDirty
    );
  }

  async function toggleInteractiveSeason(group: SeasonGroup) {
    if (interactiveSeason === group.number) {
      interactiveSeason = null;
      return;
    }
    interactiveSeason = group.number;
    interactiveErrorBySeason = { ...interactiveErrorBySeason, [group.number]: '' };
    const loadedId = group.episodes[0]?.id ?? null;
    if (loadedId !== null) {
      interactiveEpisodeBySeason = { ...interactiveEpisodeBySeason, [group.number]: loadedId };
      return;
    }
    const token = ++interactiveToken;
    interactiveLoading = group.number;
    const response = await fetchAdaptiveEpisodePage(
      (offset, limit) => listSeasonEpisodes(series.id, group.number, offset, episodeDescending, limit),
      0,
      0,
      () => token === interactiveToken,
    );
    if (!response.ok && response.aborted) return;
    if (token !== interactiveToken) return;
    interactiveLoading = null;
    if (!response.ok) {
      interactiveErrorBySeason = { ...interactiveErrorBySeason, [group.number]: response.error };
      return;
    }
    interactiveEpisodeBySeason = {
      ...interactiveEpisodeBySeason,
      [group.number]: response.page.items[0]?.id ?? null,
    };
  }

  async function loadMore(seasonNumber: number) {
    if (loadingMoreSeason !== null) return;
    loadingMoreSeason = seasonNumber;
    try {
      await onLoadMoreSeason(seasonNumber);
    } finally {
      if (loadingMoreSeason === seasonNumber) loadingMoreSeason = null;
    }
  }
</script>

<h2>{tr('Seasons & Episodes')}</h2>
<p class="muted">{tr('Changing a season updates its episodes. Series monitoring leaves individual flags intact.')}</p>

{#if seasonGroups.length > 0}
  {@const navLocked = libraryLocked || settingsDirty || detailLoading}
  <div class="season-toolbar" role="group" aria-label={tr('Episode navigation')}>
    <button type="button" disabled={navLocked} aria-pressed={episodeDescending} onclick={onToggleDescending}>
      {tr('Highest season and episode first')}
    </button>
    <button type="button" onclick={() => setAllSeasonsOpen(true)}>{tr('Expand all seasons')}</button>
    <button type="button" onclick={() => setAllSeasonsOpen(false)}>{tr('Collapse all seasons')}</button>
    <span class="episode-count" aria-live="polite">
      {tr('Showing')} {episodes.length} {tr('of')} {Math.max(episodeTotal, episodes.length)} {tr('episodes across')} {seasonGroups.length} {seasonGroups.length === 1 ? tr('season') : tr('seasons')}
    </span>
  </div>
{/if}

{#if episodes.length}
  <div class="actions episode-selection" role="group" aria-label={tr('Episode selection')}>
    <button type="button" disabled={libraryLocked} onclick={() => { selectedEpisodes = episodes.map(e => e.id); }}>
      {tr('Select all episodes')}
    </button>
    {#if selectedEpisodes.length}
      <span aria-live="polite">{selectedEpisodes.length} {tr('selected')}</span>
      <button type="button" disabled={libraryLocked} onclick={() => onMonitorSelectedEpisodes(true)}>
        {tr('Monitor selected episodes')}
      </button>
      <button type="button" disabled={libraryLocked} onclick={() => onMonitorSelectedEpisodes(false)}>
        {tr('Unmonitor selected episodes')}
      </button>
      <button type="button" disabled={libraryLocked} onclick={() => { selectedEpisodes = []; }}>
        {tr('Clear episode selection')}
      </button>
    {/if}
  </div>
{/if}

<div class="season-list" role="region" aria-label={tr('Episode list')}>
  {#each seasonGroups as group (group.number)}
    {@const isOpen = openSeasons[group.number] ?? true}
    {@const seasonSearching = searchGroupState.activeSeasons.includes(group.number)}
    {@const interactiveOpen = interactiveSeason === group.number}
    {@const interactiveEpId = group.episodes[0]?.id ?? interactiveEpisodeBySeason[group.number] ?? null}
    <div class="season-card" data-season={group.number}>
      <div class="season-header-bar">
        <div class="season-header-left">
          <button
            type="button"
            disabled={libraryLocked || settingsDirty || seasonDirty || !group.hasSeasonRecord}
            aria-pressed={group.monitored}
            onclick={() => onToggleSeasonMonitor(group.number, !group.monitored)}
          >
            {group.heading}: {group.monitored ? 'monitored' : 'unmonitored'}
          </button>
          <span class="season-progress">
            <progress aria-label={group.heading} value={group.fileCount} max={Math.max(group.totalCount, 1)}></progress>
            <span class="progress-text">{group.fileCount} / {group.totalCount}</span>
          </span>
          {#if seasonSearching}
            <span class="season-status" role="status">{tr('Searching…')}</span>
          {/if}
        </div>
        <div class="season-header-actions" role="group" aria-label={tr('{0} search actions', { 0: group.heading })}>
          <button
            type="button"
            disabled={autoSearchDisabled(group)}
            onclick={() => onAutoSearchSeason(group.number)}
          >
            {tr('Search')} {group.heading}
          </button>
          <button
            type="button"
            disabled={libraryLocked || settingsDirty || fileDirty || seasonDirty || group.totalCount === 0}
            aria-expanded={interactiveOpen}
            onclick={() => void toggleInteractiveSeason(group)}
          >
            {interactiveOpen ? tr('Close interactive search') : tr('Interactive search')} {group.heading}
          </button>
        </div>
      </div>

      {#if interactiveOpen}
        <div class="season-interactive">
          {#if interactiveLoading === group.number}
            <p role="status">{tr('Loading season episodes…')}</p>
          {:else if interactiveErrorBySeason[group.number]}
            <p role="alert" class="error">{interactiveErrorBySeason[group.number]}</p>
          {:else if interactiveEpId === null}
            <p role="status">{tr('No episodes in this season.')}</p>
          {:else}
            {#key `${series.id}:season:${group.number}:${interactiveEpId}`}
              <ReleaseSearchPanel
                target={{ media_type: 'episode', id: interactiveEpId }}
                season={group.number}
                label={group.heading}
                initialSearch="interactive"
                onsettings={onOpenDelaySettings}
              />
            {/key}
          {/if}
        </div>
      {/if}

      <details
        class="season-details"
        open={isOpen}
        ontoggle={event => { openSeasons[group.number] = event.currentTarget.open; }}
      >
        <summary class="season-summary">
          <span class="season-summary-title">{group.heading}</span>
          <span class="season-summary-count">
            {group.totalCount} {group.totalCount === 1 ? tr('episode') : tr('episodes')}
          </span>
        </summary>
        {#if group.episodes.length}
          <div class="table-scroll" role="region" aria-label={group.heading} use:scrollable>
            <table>
              <thead>
                <tr>
                  <th scope="col">{tr('Episode')}</th>
                  <th scope="col">{tr('Air date')}</th>
                  <th scope="col">{tr('Monitoring')}</th>
                  <th scope="col">{tr('File / import')}</th>
                </tr>
              </thead>
              <tbody>
                {#each group.episodes as episode (episode.id)}
                  {@const air = episodeAirDate(episode.air_date_utc, episode.air_date, clock)}
                  <tr>
                    <td>
                      <input
                        type="checkbox"
                        aria-label={tr('Select S{0} E{1} {2}', { 0: episode.season, 1: episode.number, 2: episode.title })}
                        bind:group={selectedEpisodes}
                        value={episode.id}
                        disabled={libraryLocked}
                      />
                      <strong>S{episode.season} E{episode.number}</strong><br />
                      <button
                        type="button"
                        aria-label={`Details for ${episode.title}`}
                        onclick={() => onOpenEpisodeDialog(episode.id)}
                      >
                        {episode.title}
                      </button>
                      {#if episode.overview}
                        <details><summary>{tr('Overview')}</summary>{episode.overview}</details>
                      {/if}
                    </td>
                    <td>
                      {air?.label ?? tr('Unknown')}
                      {#if air?.future}<br /><strong>{tr('Not aired yet')}</strong>{/if}
                    </td>
                    <td>
                      <button
                        type="button"
                        disabled={libraryLocked}
                        aria-pressed={episode.monitored}
                        onclick={() => onMonitorEpisode(episode)}
                      >
                        {episode.monitored ? tr('Unmonitor') : tr('Monitor')} {episode.title}
                      </button>
                    </td>
                    <td>
                      <button type="button" onclick={() => onOpenEpisodeSearch(episode.id)}>
                        {tr('Search releases for')} {episode.title}
                      </button>
                      <button type="button" onclick={() => onOpenEpisodeDialog(episode.id, 'automatic')}>
                        Search and download best match for {episode.title}
                      </button>
                      {#if episode.has_file}
                        <p>{episode.quality_name || tr('Quality unknown')}</p>
                        {#if episode.file_path}
                          {@const root = series.path.replace(/\/$/, '') + '/'}
                          {#if episode.file_path.startsWith(root)}
                            <span class="path">{episode.file_path.slice(root.length)}</span>
                            <details><summary>{tr('Full path')}</summary><span class="path">{episode.file_path}</span></details>
                          {:else}
                            <span class="path">{episode.file_path}</span>
                          {/if}
                        {/if}
                        <button
                          type="button"
                          aria-pressed={selectedImportEpisodeId === episode.id}
                          disabled={manualWriteBusy}
                          onclick={() => onOpenEpisodeImport(episode.id)}
                        >
                          {tr('Replace')} {episode.title} {tr('file')}
                        </button>
                      {:else}
                        <button
                          type="button"
                          aria-pressed={selectedImportEpisodeId === episode.id}
                          disabled={manualWriteBusy}
                          onclick={() => onOpenEpisodeImport(episode.id)}
                        >
                          {tr('Import')} {episode.title}
                        </button>
                      {/if}
                    </td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {:else}
          <p class="season-empty">{tr('No episodes in this season.')}</p>
        {/if}
        {#if group.hasUnloaded}
          <div class="season-load-more">
            <button
              type="button"
              disabled={loadingMoreSeason !== null || libraryLocked}
              onclick={() => void loadMore(group.number)}
            >
              {loadingMoreSeason === group.number
                ? tr('Loading episodes…')
                : tr('Load remaining episodes for {0} ({1} of {2} shown)', { 0: group.heading, 1: group.episodes.length, 2: group.totalCount })}
            </button>
          </div>
        {/if}
      </details>
    </div>
  {:else}
    <p>{tr('No episodes in this catalogue.')}</p>
  {/each}
</div>

<style>
  .season-toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: .5rem;
    margin: .75rem 0;
  }
  .episode-count { color: var(--muted, #485f72); font-size: .88rem; }
  .episode-selection { margin-bottom: .75rem; align-items: center; }
  .season-card {
    border: 1px solid #cbd5de;
    border-radius: .5rem;
    margin-bottom: 1rem;
    overflow: hidden;
  }
  .season-header-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: .5rem .75rem;
    padding: .65rem .85rem;
    background: #eef3f8;
    border-bottom: 1px solid #cbd5de;
  }
  :global(html[data-theme="dark"]) .season-header-bar {
    background: #1e3142;
    border-bottom-color: #495d6f;
  }
  .season-header-left, .season-header-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: .45rem;
  }
  .season-progress {
    display: inline-flex;
    align-items: center;
    gap: .4rem;
    font-size: .85rem;
  }
  .season-progress progress { width: 6rem; height: .75rem; }
  .progress-text { font-weight: 600; }
  .season-status { font-size: .82rem; font-weight: 600; color: var(--link, #164f95); }
  .season-interactive { padding: .5rem .85rem; border-bottom: 1px solid #cbd5de; }
  .season-details { margin: 0; }
  .season-summary {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: .5rem;
    padding: .55rem .85rem;
    cursor: pointer;
    font-weight: 600;
  }
  .season-summary-count { font-weight: 400; font-size: .85rem; color: var(--muted, #485f72); }
  .season-empty { padding: .75rem .85rem; margin: 0; }
  .season-load-more { padding: .6rem .85rem; }
  .table-scroll { overflow-x: auto; }
  table { border-collapse: collapse; width: 100%; text-align: left; }
  th, td { padding: .7rem .55rem; border-bottom: 1px solid #dce3e9; vertical-align: top; }
  th { font-size: .85rem; }
  td button { font-size: .85rem; margin-bottom: .3rem; }
  td details { margin: .4rem 0; overflow-wrap: anywhere; }
</style>
