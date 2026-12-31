<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount } from 'svelte';
  import type { MovieCredit } from './api.generated';
  import { listMovieAlternativeTitles, listMovieCredits } from './api';
  import { artworkSrc } from './collections-view';
  import ArtworkImage from './ArtworkImage.svelte';
  import { thumbnailPath } from './artwork';
  import { creditedPeople, leadingPeople } from './movie-credits';

  const tr = useTranslation();

  let { movieId }: { movieId: number } = $props();
  let titles = $derived(listMovieAlternativeTitles(movieId));
  let credits: MovieCredit[] = $state([]);
  let loading = $state(true), error = $state('');
  let showAll = $state(false);
  let alive = true, generation = 0;
  const groups = [{kind: 'cast', label: 'Cast'}, {kind: 'crew', label: 'Crew'}] as const;
  const personLink = (id: number) => Number.isSafeInteger(id) && id > 0 ? `https://www.themoviedb.org/person/${id}` : null;
  // Headshots come from hrrdarr's artwork cache, never straight from the provider.
  const headshot = (credit: MovieCredit): string | null => thumbnailPath(artworkSrc(credit.headshot));
  async function load() {
    const captured = movieId, version = ++generation;
    loading = true; error = ''; credits = [];
    const result = await listMovieCredits(captured);
    if (!alive || version !== generation || captured !== movieId) return;
    loading = false;
    if (!result.ok) { error = result.error; return; }
    // The metadata contract caps a movie at 500 credits; never silently show an incomplete cast.
    if (result.data.offset !== 0 || result.data.items.length !== result.data.total || result.data.total > 500) {
      error = 'The complete movie credits could not be loaded.'; return;
    }
    credits = result.data.items;
  }
  onMount(() => { void load(); return () => { alive = false; ++generation; }; });
</script>

<section aria-label={tr("Alternative titles")}>
  <h2>{tr("Alternative titles")}</h2>
  {#await titles}
    <p role="status">{tr("Loading alternative titles…")}</p>
  {:then result}
    {#if !result.ok}
      <p role="alert" class="error">{result.error}</p>
      <button type="button" onclick={() => titles = listMovieAlternativeTitles(movieId)}>{tr("Retry alternative titles")}</button>
    {:else if result.data.length}
      <ul>{#each result.data as title}<li>{title}</li>{/each}</ul>
    {:else}
      <p>{tr("No alternative titles recorded.")}</p>
    {/if}
  {/await}
</section>

<section class="movie-credits" aria-label={tr("Movie credits")} aria-busy={loading}>
  <h2>{tr("Cast and crew")}</h2>
  {#if loading}
    <p role="status">{tr("Loading movie credits…")}</p>
  {:else if error}
    <p role="alert" class="error">{tr(error)}</p>
    <button type="button" onclick={() => void load()}>{tr("Retry movie credits")}</button>
  {:else}
    <button type="button" onclick={() => void load()}>{tr("Reload movie credits")}</button>
    {#if credits.length === 0}
      <p>{tr("No credits available for this movie.")}</p>
    {:else}
      {#each groups as group (group.kind)}
        {@const everyone = creditedPeople(credits, group.kind)}
        {@const members = showAll ? everyone : leadingPeople(everyone, group.kind)}
        <section aria-label={group.label}>
          <h3>{group.label}</h3>
          {#if everyone.length === 0}<p>No {group.kind} {tr("credits available.")}</p>
          {:else if members.length === 0}<p>{tr("No director or writer recorded.")}</p>
          {:else}
            <ul>
              {#each members as { person: credit, roles } (credit.id)}
                {@const photo = headshot(credit)}
                {@const link = personLink(credit.person_tmdb_id)}
                <li data-credit-id={credit.id}>
                  <span class="headshot"><ArtworkImage path={photo} alt="" fallback="No headshot" /></span>
                  <div>
                    {#if link}<a href={link} target="_blank" rel="noopener noreferrer">{credit.person_name}<span class="link-note">{' (TMDb)'}</span></a>
                    {:else}<span>{credit.person_name}</span>{/if}
                    {#each roles as role (role.id)}
                      <p><span>{role.name}</span>{#if role.department}<span class="department"> · {role.department}</span>{/if}</p>
                    {/each}
                  </div>
                </li>
              {/each}
            </ul>
          {/if}
        </section>
      {/each}
      {#if showAll || groups.some(({ kind }) => { const everyone = creditedPeople(credits, kind); return leadingPeople(everyone, kind).length < everyone.length; })}
        <button type="button" aria-expanded={showAll} onclick={() => showAll = !showAll}>{showAll ? tr('Show fewer credits') : tr('Show all cast and crew')}</button>
      {/if}
    {/if}
  {/if}
</section>

<style>
  .movie-credits { border-top: 1px solid #cbd5de; margin-top: 1.5rem; padding-top: 1rem; }
  h2 { margin-top: 0; }
  ul { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 15rem), 1fr)); gap: 1rem; list-style: none; padding: 0; }
  li { overflow-wrap: anywhere; display: flex; gap: .75rem; min-width: 0; align-items: flex-start; }
  li div { min-width: 0; overflow-wrap: anywhere; }
  .headshot { display: block; width: 4rem; height: 6rem; flex: 0 0 4rem; border-radius: .25rem; overflow: hidden; }
  p { margin-block: .35rem; }
  .department, .link-note { color:var(--muted, #526574); font-size: .85rem; }
</style>
