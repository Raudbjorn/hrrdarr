<script lang="ts">
  import { useTranslation } from './i18n';
  const tr = useTranslation();
  // Read-only movie facts: translated and original titles, overview, certification, ratings and
  // collection links. Reading never refreshes metadata; a superseded or late response is ignored.
  import { onMount } from 'svelte';
  import type { MovieFacts, MovieRuntimeFormat } from './api.generated';
  import { getMovieFacts } from './api';
  import { movieTrailers, ratingsLabel, titleLines } from './collections-view';
  import { parseLocalDate, type calendarClock } from './calendar-view';
  import { formatMovieRuntime } from './display';

  let { movieId, clock, runtimeFormat = 'hours_minutes', oncollection, onfacts }: {
    movieId: number;
    clock?: ReturnType<typeof calendarClock>;
    runtimeFormat?: MovieRuntimeFormat;
    oncollection: (id: number) => void;
    onfacts?: (facts: MovieFacts | null) => void;
  } = $props();
  function releaseDate(value: string) {
    const day = value.slice(0, 10);
    return clock && parseLocalDate(day) ? clock.label(day) : day;
  }
  let facts = $state<MovieFacts | null>(null), loading = $state(true), error = $state('');
  let alive = true, generation = 0;
  const lines = $derived(facts ? titleLines(facts) : null);
  const trailers = $derived(facts ? movieTrailers(facts.tmdb_id) : null);

  async function load() {
    const captured = movieId, version = ++generation;
    loading = true; error = '';
    const result = await getMovieFacts(captured);
    if (!alive || version !== generation || captured !== movieId) return;
    loading = false;
    if (!result.ok) {
      error = `Movie details could not be loaded: ${result.error}`;
      onfacts?.(null);
      return;
    }
    facts = result.data;
    onfacts?.(result.data);
  }
  onMount(() => {
    void load();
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
    <dl>
      <dt>{tr("Title")}</dt><dd data-fact="title">{lines.primary}</dd>
      {#each lines.secondary as line}<dt class="sr-only">{tr("Also known as")}</dt><dd>{line}</dd>{/each}
      {#each facts.collections ?? [] as [id, title]}
        <dt>Collection</dt><dd><button type="button" onclick={() => oncollection(id)}>{title}</button></dd>
      {/each}
      <dt>{tr("Tags")}</dt><dd>{(facts.tags ?? []).join(', ') || tr('No tags')}</dd>
      <dt>{tr("Original language")}</dt><dd>{facts.original_language ?? tr('Unknown')}</dd>
      {#if trailers}
        <dt>{tr("Trailers")}</dt><dd><a href={trailers} target="_blank" rel="noopener noreferrer">{tr("View trailers on TMDB")}</a></dd>
      {/if}
      {#if facts.status}<dt>{tr("Status")}</dt><dd>{facts.status}</dd>{/if}
      {#if facts.runtime}<dt>{tr("Runtime")}</dt><dd data-fact="runtime">{formatMovieRuntime(facts.runtime, runtimeFormat)}</dd>{/if}
      {#if facts.in_cinemas}<dt>Cinema</dt><dd>{releaseDate(facts.in_cinemas)}</dd>{/if}
      {#if facts.digital_release}<dt>{tr("Digital")}</dt><dd>{releaseDate(facts.digital_release)}</dd>{/if}
      {#if facts.physical_release}<dt>{tr("Physical")}</dt><dd>{releaseDate(facts.physical_release)}</dd>{/if}
      <dt>{tr("Certification")}</dt><dd data-fact="certification">{facts.certification ?? tr('Not rated')}</dd>
      <dt>{tr("Ratings")}</dt><dd data-fact="ratings">{(facts.ratings ?? []).length ? ratingsLabel(facts.ratings) : tr('No ratings recorded')}</dd>
      {#if facts.studio}<dt>{tr("Studio")}</dt><dd>{facts.studio}</dd>{/if}
      {#if (facts.genres ?? []).length}<dt>{tr("Genres")}</dt><dd>{facts.genres.join(', ')}</dd>{/if}
    </dl>
    {#if facts.overview}<p class="overview">{facts.overview}</p>{/if}
  {/if}
</section>

<style>
  .movie-facts { border-top: 1px solid #cbd5de; margin-top: 1rem; padding-top: 1rem; }
  h2 { margin-top: 0; }
  dl { display: grid; grid-template-columns: max-content 1fr; gap: .25rem .75rem; margin: 0; min-width: 0; overflow-wrap: anywhere; }
  dt { font-weight: 600; }
  dd { margin: 0; }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
  .overview { max-width: 60rem; margin-top: .75rem; }
  @media (max-width: 36rem) {
    dl { grid-template-columns: 1fr; }
    dd { margin-bottom: .5rem; }
  }
</style>
