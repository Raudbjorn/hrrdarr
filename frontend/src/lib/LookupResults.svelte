<script lang="ts">
  import { useTranslation } from './i18n';
  import type { LookupResult } from './api.generated';
  import { libraryHash } from './routes';
  import { artworkSrc } from './collections-view';
  import ArtworkImage from './ArtworkImage.svelte';
  import { thumbnailPath } from './artwork';

  const tr = useTranslation();

  let { results, disabled, onchoose }: { results: readonly LookupResult[]; disabled: boolean; onchoose: (result: LookupResult) => void } = $props();
  const facts = (result: LookupResult) => [result.studio, result.status?.replaceAll('_', ' ')].filter(Boolean).join(' · ');
</script>

<ul class="lookup-results" aria-label={tr("Catalogue results")}>
  {#each results as result (`${result.media_type}:${result.external_id}`)}
    <li data-result={result.external_id}>
      <span class="poster"><ArtworkImage path={thumbnailPath(artworkSrc(result.poster))} alt="" fallback="No poster" /></span>
      <div>
        <button {disabled} onclick={() => onchoose(result)}>{result.title} {result.year ?? ''}<small>{result.media_type === 'tv' ? 'TVDB' : 'TMDB'} {result.external_id}</small></button>
        {#if result.library_id !== null}<p><a href={libraryHash(result.media_type, result.library_id)}>{tr("Already in your library: open")} {result.title}</a></p>{/if}
        {#if facts(result)}<p class="muted">{facts(result)}</p>{/if}
        {#if result.overview}<p class="overview">{result.overview}</p>{/if}
      </div>
    </li>
  {/each}
</ul>

<style>
  ul { list-style: none; padding: 0; display: grid; gap: .75rem; max-width: 48rem; }
  li { display: flex; gap: .75rem; align-items: flex-start; }
  li > div { min-width: 0; flex: 1; overflow-wrap: anywhere; }
  .poster { flex: 0 0 4rem; width: 4rem; height: 6rem; border-radius: .25rem; overflow: hidden; }
  button { width: 100%; text-align: left; }
  small { display: block; font-size: .8rem; color: var(--muted, #596b7b); }
  p { margin: .25rem 0 0; font-size: .9rem; }
  .overview { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3; line-clamp: 3; overflow: hidden; }
</style>
