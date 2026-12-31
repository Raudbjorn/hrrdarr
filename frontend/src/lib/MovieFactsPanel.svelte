<script lang="ts">
  import { useTranslation } from './i18n';
  const tr = useTranslation();
  // Read-only movie facts: translated and original titles, overview, certification, ratings and
  // poster. Reading never refreshes metadata; a superseded or late response is ignored.
  import { onMount } from 'svelte';
  import type { MovieFacts } from './api.generated';
  import { getHistory, getMovieFacts } from './api';
  import { describeHistoryPage, type HistoryPageView } from './history-view';
  import { formatInstant } from './instant';
  import ArtworkImage from './ArtworkImage.svelte';
  import { thumbnailPath } from './artwork';
  import { artworkSrc, movieTrailers, ratingsLabel, titleLines } from './collections-view';

  import { parseLocalDate, type calendarClock } from './calendar-view';

  let { movieId, clock, oncollection }: {
    movieId: number; clock?: ReturnType<typeof calendarClock>; oncollection: (id: number) => void;
  } = $props();
  function releaseDate(value: string) {
    const day = value.slice(0, 10);
    return clock && parseLocalDate(day) ? clock.label(day) : day;
  }
  let facts = $state<MovieFacts | null>(null), loading = $state(true), error = $state('');
  let alive = true, generation = 0;
  const lines = $derived(facts ? titleLines(facts) : null);
  const trailers = $derived(facts ? movieTrailers(facts.tmdb_id) : null);
  let history = $state<HistoryPageView | null>(null), historyLoading = $state(true), historyError = $state('');
  let historyOffset = 0;

  async function loadHistory(offset: number) {
    const captured = movieId;
    historyOffset = offset;
    historyLoading = true;
    historyError = '';
    const result = await getHistory({ media_type: 'movies', movie_id: captured, limit: 10, offset });
    if (!alive || captured !== movieId) return;
    historyLoading = false;
    if (!result.ok) { historyError = result.error; return; }
    const page = describeHistoryPage(result.data);
    if (page.kind === 'error') { historyError = page.message; return; }
    history = page.view;
  }

  async function load() {
    const captured = movieId, version = ++generation;
    loading = true; error = '';
    const result = await getMovieFacts(captured);
    if (!alive || version !== generation || captured !== movieId) return;
    loading = false;
    if (!result.ok) { error = `Movie details could not be loaded: ${result.error}`; return; }
    facts = result.data;
  }
  onMount(() => {
    void load();
    void loadHistory(0);
    return () => { alive = false; ++generation; };
  });
</script>

<section class="movie-facts" aria-label={tr("Movie details")} aria-busy={loading}>
  <h2>{tr("Details")}</h2>
  {#if loading && !facts}
    <p role="status">{tr("Loading movie details…")}</p>
  {:else if error}
    <p role="alert" class="error">{tr(error)}</p>
    <button type="button" onclick={() => void load()}>{tr("Retry movie details")}</button>
  {:else if facts && lines}
    <div class="facts">
      <!-- ArtworkImage sends an installed session's tab proof, which a plain <img src> cannot. -->
      <span class="poster"><ArtworkImage path={thumbnailPath(artworkSrc(facts.poster))} alt={tr('{0} poster', { 0: lines.primary })} fallback="No poster" /></span>
      <dl>
        <dt>{tr("Title")}</dt><dd data-fact="title">{lines.primary}</dd>
        {#each lines.secondary as line}<dt class="sr-only">{tr("Also known as")}</dt><dd>{line}</dd>{/each}
        {#each facts.collections as [id, title]}
          <dt>Collection</dt><dd><button type="button" onclick={() => oncollection(id)}>{title}</button></dd>
        {/each}
        <dt>{tr("Tags")}</dt><dd>{facts.tags.join(', ') || tr('No tags')}</dd>
        <dt>{tr("Original language")}</dt><dd>{facts.original_language ?? tr('Unknown')}</dd>
        {#if trailers}
          <dt>{tr("Trailers")}</dt><dd><a href={trailers} target="_blank" rel="noopener noreferrer">{tr("View trailers on TMDB")}</a></dd>
        {/if}
        {#if facts.status}<dt>{tr("Status")}</dt><dd>{facts.status}</dd>{/if}
        {#if facts.runtime}<dt>{tr("Runtime")}</dt><dd>{facts.runtime} {tr("min")}</dd>{/if}
        {#if facts.in_cinemas}<dt>Cinema</dt><dd>{releaseDate(facts.in_cinemas)}</dd>{/if}
        {#if facts.digital_release}<dt>{tr("Digital")}</dt><dd>{releaseDate(facts.digital_release)}</dd>{/if}
        {#if facts.physical_release}<dt>{tr("Physical")}</dt><dd>{releaseDate(facts.physical_release)}</dd>{/if}
        <dt>{tr("Certification")}</dt><dd data-fact="certification">{facts.certification ?? tr('Not rated')}</dd>
        <dt>{tr("Ratings")}</dt><dd data-fact="ratings">{facts.ratings.length ? ratingsLabel(facts.ratings) : tr('No ratings recorded')}</dd>
        {#if facts.studio}<dt>{tr("Studio")}</dt><dd>{facts.studio}</dd>{/if}
        {#if facts.genres.length}<dt>{tr("Genres")}</dt><dd>{facts.genres.join(', ')}</dd>{/if}
      </dl>
    </div>
    {#if facts.overview}<p class="overview">{facts.overview}</p>{/if}
  {/if}
</section>

<section aria-label={tr("Movie history")} aria-busy={historyLoading}>
  <h2>{tr("Movie history")}</h2>
  {#if historyLoading}
    <p role="status">{tr("Loading movie history…")}</p>
  {:else if historyError}
    <p role="alert">{tr("Movie history could not be loaded:")} {historyError}</p>
    <button type="button" onclick={() => void loadHistory(historyOffset)}>{tr("Retry movie history")}</button>
  {:else if history}
    {#each history.events as event}
      <details>
        <summary>{event.eventLabel} · <time datetime={event.time}>{formatInstant(event.time)}</time></summary>
        <dl>
          {#each [...event.columns, ...event.facts] as fact}
            {#if fact.recorded}<dt>{fact.label}</dt><dd>{fact.value}</dd>{/if}
          {/each}
        </dl>
      </details>
    {:else}
      <p>{tr("No history recorded for this movie.")}</p>
    {/each}
    {#if history.total > history.limit}
      <p role="status">{history.rangeLabel}</p>
      <button type="button" disabled={history.prevOffset === null} onclick={() => void loadHistory(history!.prevOffset!)}>{tr("Previous events")}</button>
      <button type="button" disabled={history.nextOffset === null} onclick={() => void loadHistory(history!.nextOffset!)}>{tr("Next events")}</button>
      {#if history.beyondOffsetCap}<p>{tr("Use the History page to filter older events by date.")}</p>{/if}
    {/if}
  {/if}
</section>

<style>
  .movie-facts { border-top: 1px solid #cbd5de; margin-top: 1.5rem; padding-top: 1rem; }
  h2 { margin-top: 0; }
  .facts { display: flex; gap: 1rem; align-items: flex-start; }
  .poster { display: block; width: 6rem; height: 9rem; flex: 0 0 6rem; border-radius: .25rem; overflow: hidden; }
  dl { display: grid; grid-template-columns: max-content 1fr; gap: .25rem .75rem; margin: 0; min-width: 0; overflow-wrap: anywhere; }
  dt { font-weight: 600; }
  dd { margin: 0; }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
  .overview { max-width: 60rem; }
  details { margin-bottom: .5rem; }
  summary { cursor: pointer; }
  @media (max-width: 36rem) {
    .facts { flex-direction: column; }
    dl { grid-template-columns: 1fr; }
    dd { margin-bottom: .5rem; }
  }
</style>
