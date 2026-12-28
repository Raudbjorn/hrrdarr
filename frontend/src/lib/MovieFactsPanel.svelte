<script lang="ts">
  // Read-only movie facts: translated and original titles, overview, certification, ratings and
  // poster. Reading never refreshes metadata; a superseded or late response is ignored.
  import { onMount } from 'svelte';
  import type { MovieFacts } from './api.generated';
  import { getMovieFacts } from './api';
  import ArtworkImage from './ArtworkImage.svelte';
  import { thumbnailPath } from './artwork';
  import { artworkSrc, ratingsLabel, titleLines } from './collections-view';

  import { parseLocalDate, type calendarClock } from './calendar-view';

  let { movieId, clock }: { movieId: number; clock?: ReturnType<typeof calendarClock> } = $props();
  function releaseDate(value: string) {
    const day = value.slice(0, 10);
    return clock && parseLocalDate(day) ? clock.label(day) : day;
  }
  let facts = $state<MovieFacts | null>(null), loading = $state(true), error = $state('');
  let alive = true, generation = 0;
  const lines = $derived(facts ? titleLines(facts) : null);

  async function load() {
    const captured = movieId, version = ++generation;
    loading = true; error = '';
    const result = await getMovieFacts(captured);
    if (!alive || version !== generation || captured !== movieId) return;
    loading = false;
    if (!result.ok) { error = `Movie details could not be loaded: ${result.error}`; return; }
    facts = result.data;
  }
  onMount(() => { void load(); return () => { alive = false; ++generation; }; });
</script>

<section class="movie-facts" aria-label="Movie details" aria-busy={loading}>
  <h2>Details</h2>
  {#if loading && !facts}
    <p role="status">Loading movie details…</p>
  {:else if error}
    <p role="alert" class="error">{error}</p>
    <button type="button" onclick={() => void load()}>Retry movie details</button>
  {:else if facts && lines}
    <div class="facts">
      <!-- ArtworkImage sends an installed session's tab proof, which a plain <img src> cannot. -->
      <span class="poster"><ArtworkImage path={thumbnailPath(artworkSrc(facts.poster))} alt={`${lines.primary} poster`} fallback="No poster" /></span>
      <dl>
        <dt>Title</dt><dd data-fact="title">{lines.primary}</dd>
        {#each lines.secondary as line}<dt class="sr-only">Also known as</dt><dd>{line}</dd>{/each}
        {#if facts.status}<dt>Status</dt><dd>{facts.status}</dd>{/if}
        {#if facts.runtime}<dt>Runtime</dt><dd>{facts.runtime} min</dd>{/if}
        {#if facts.in_cinemas}<dt>Cinema</dt><dd>{releaseDate(facts.in_cinemas)}</dd>{/if}
        {#if facts.digital_release}<dt>Digital</dt><dd>{releaseDate(facts.digital_release)}</dd>{/if}
        {#if facts.physical_release}<dt>Physical</dt><dd>{releaseDate(facts.physical_release)}</dd>{/if}
        <dt>Certification</dt><dd data-fact="certification">{facts.certification ?? 'Not rated'}</dd>
        <dt>Ratings</dt><dd data-fact="ratings">{facts.ratings.length ? ratingsLabel(facts.ratings) : 'No ratings recorded'}</dd>
        {#if facts.studio}<dt>Studio</dt><dd>{facts.studio}</dd>{/if}
        {#if facts.genres.length}<dt>Genres</dt><dd>{facts.genres.join(', ')}</dd>{/if}
      </dl>
    </div>
    {#if facts.overview}<p class="overview">{facts.overview}</p>{/if}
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
</style>
