<script module lang="ts">
  import type { SearchMode } from '../../lib/api.generated';
  export type MovieDetailTab = 'files' | 'extras' | 'cast' | 'history' | 'search';
  export type MovieSearchRequest = { mode: SearchMode; nonce: number };
</script>

<script lang="ts">
  import { untrack, type Snippet } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { LibraryItem, MediaDomain } from '../../lib/api.generated';
  import MovieCreditsPanel from '../../lib/MovieCreditsPanel.svelte';
  import ReleaseSearchPanel from '../../lib/ReleaseSearchPanel.svelte';
  import MovieExtraFilesTab from './MovieExtraFilesTab.svelte';
  import TitleHistoryTab from './TitleHistoryTab.svelte';

  const tr = useTranslation();

  const TABS: readonly { id: MovieDetailTab; label: string }[] = [
    { id: 'files', label: 'Files' },
    { id: 'extras', label: 'Extra Files' },
    { id: 'cast', label: 'Cast & Crew' },
    { id: 'history', label: 'History' },
    { id: 'search', label: 'Search' },
  ];

  let {
    movie,
    activeTab = $bindable<MovieDetailTab>('files'),
    searchRequest = null,
    extraRefreshVersion = 0,
    onOpenDelaySettings,
    filesPanel,
  }: {
    movie: LibraryItem | null;
    activeTab: MovieDetailTab;
    searchRequest?: MovieSearchRequest | null;
    extraRefreshVersion?: number;
    onOpenDelaySettings: (domain: MediaDomain) => void;
    filesPanel: Snippet;
  } = $props();

  let tabButtons: Array<HTMLButtonElement | undefined> = [];

  // Keep the search panel mounted once opened for the current movie and consume each explicit
  // toolbar search request once so revisiting the Search tab never replays an automatic search.
  let mountedSearchMovieId = $state<number | null>(null);
  let mountedSearchMode = $state<SearchMode | false>('interactive');
  let mountedSearchKey = $state(0);
  let consumedNonce = 0;

  $effect(() => {
    const movieId = movie?.id ?? null;
    const req = searchRequest;
    const tab = activeTab;
    untrack(() => {
      if (movieId === null) {
        mountedSearchMovieId = null;
        return;
      }
      if (mountedSearchMovieId !== null && mountedSearchMovieId !== movieId) {
        mountedSearchMovieId = null;
      }
      if (req && req.nonce !== consumedNonce) {
        consumedNonce = req.nonce;
        mountedSearchMovieId = movieId;
        mountedSearchMode = req.mode;
        mountedSearchKey += 1;
        return;
      }
      if (tab === 'search' && mountedSearchMovieId !== movieId) {
        mountedSearchMovieId = movieId;
        mountedSearchMode = 'interactive';
        mountedSearchKey += 1;
      }
    });
  });

  const displayTitle = $derived(movie ? (movie.translated_title ?? movie.title) : '');
  const searchLabel = $derived(movie ? (movie.year ? `${movie.title} (${movie.year})` : movie.title) : '');

  function activateByIndex(index: number) {
    const wrapped = (index + TABS.length) % TABS.length;
    activeTab = TABS[wrapped].id;
    tabButtons[wrapped]?.focus();
  }

  function handleKeydown(event: KeyboardEvent, index: number) {
    if (event.key === 'ArrowRight') {
      event.preventDefault();
      activateByIndex(index + 1);
    } else if (event.key === 'ArrowLeft') {
      event.preventDefault();
      activateByIndex(index - 1);
    } else if (event.key === 'Home') {
      event.preventDefault();
      activateByIndex(0);
    } else if (event.key === 'End') {
      event.preventDefault();
      activateByIndex(TABS.length - 1);
    }
  }
</script>

<section class="movie-tabs" aria-label={tr('Movie sections')}>
  <div class="tab-bar" role="tablist" aria-label={tr('Movie views')}>
    {#each TABS as tab, index (tab.id)}
      <button
        bind:this={tabButtons[index]}
        type="button"
        role="tab"
        id={`movie-tab-${tab.id}`}
        aria-selected={activeTab === tab.id}
        aria-controls={`movie-panel-${tab.id}`}
        tabindex={activeTab === tab.id ? 0 : -1}
        onclick={() => { activeTab = tab.id; }}
        onkeydown={event => handleKeydown(event, index)}
      >
        {tr(tab.label)}
      </button>
    {/each}
  </div>

  <div
    id="movie-panel-files"
    role="tabpanel"
    aria-labelledby="movie-tab-files"
    hidden={activeTab !== 'files'}
  >
    {@render filesPanel()}
  </div>

  <div
    id="movie-panel-extras"
    role="tabpanel"
    aria-labelledby="movie-tab-extras"
    hidden={activeTab !== 'extras'}
  >
    {#if activeTab === 'extras' && movie}
      {#key movie.id}
        <MovieExtraFilesTab
          movieId={movie.id}
          title={displayTitle}
          refreshVersion={extraRefreshVersion}
        />
      {/key}
    {/if}
  </div>

  <div
    id="movie-panel-cast"
    role="tabpanel"
    aria-labelledby="movie-tab-cast"
    hidden={activeTab !== 'cast'}
  >
    {#if activeTab === 'cast' && movie}
      {#key movie.id}
        <MovieCreditsPanel movieId={movie.id} />
      {/key}
    {/if}
  </div>

  <div
    id="movie-panel-history"
    role="tabpanel"
    aria-labelledby="movie-tab-history"
    hidden={activeTab !== 'history'}
  >
    {#if activeTab === 'history' && movie}
      {#key movie.id}
        <TitleHistoryTab domain="movies" id={movie.id} title={displayTitle} />
      {/key}
    {/if}
  </div>

  <div
    id="movie-panel-search"
    role="tabpanel"
    aria-labelledby="movie-tab-search"
    hidden={activeTab !== 'search'}
  >
    {#if movie && mountedSearchMovieId === movie.id}
      {#key `${movie.id}:${mountedSearchKey}`}
        <ReleaseSearchPanel
          target={{ media_type: 'movie', id: movie.id }}
          label={searchLabel}
          initialSearch={mountedSearchMode}
          onsettings={onOpenDelaySettings}
        />
      {/key}
    {/if}
  </div>
</section>

<style>
  .movie-tabs { margin-top: 1.25rem; }
  .tab-bar {
    display: flex;
    flex-wrap: wrap;
    gap: .45rem;
    border-bottom: 1px solid #cbd5de;
    padding-bottom: .5rem;
    margin-bottom: .75rem;
  }
  .tab-bar button[aria-selected="true"] {
    background: #e0ebfb;
    border-color: #245ba8;
    color: #173f79;
    font-weight: 650;
  }
  :global(html[data-theme="dark"]) .tab-bar button[aria-selected="true"] {
    background: #285782;
    border-color: #86c9ff;
    color: #ffffff;
  }
</style>
