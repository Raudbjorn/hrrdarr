<script lang="ts">
  import type { Snippet } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { LibraryItem, SeriesAlternateTitle } from '../../lib/api.generated';
  import ArtworkImage from '../../lib/ArtworkImage.svelte';
  import { thumbnailPath } from '../../lib/artwork';
  import { artworkSrc } from '../../lib/collections-view';
  import { permalinkHash } from '../../lib/routes';
  import type { ExternalLink } from '../../lib/detail-links';
  import ExternalIdLinks from './ExternalIdLinks.svelte';
  import SeriesAlternateTitles from './SeriesAlternateTitles.svelte';

  const tr = useTranslation();

  let {
    item,
    poster = null,
    fanart = null,
    originalTitle = null,
    statusText = null,
    networkOrStudio = null,
    certification = null,
    genres = [],
    runtime = null,
    alternateTitles = [],
    links = [],
    statusSlot,
    toolbar,
  }: {
    item: LibraryItem;
    poster?: string | null;
    fanart?: string | null;
    originalTitle?: string | null;
    statusText?: string | null;
    networkOrStudio?: string | null;
    certification?: string | null;
    genres?: readonly string[];
    runtime?: number | null;
    alternateTitles?: readonly SeriesAlternateTitle[];
    links?: readonly ExternalLink[];
    statusSlot?: Snippet;
    toolbar?: Snippet;
  } = $props();

  const primaryTitle = $derived(item.translated_title ?? item.title);
  const posterUrl = $derived(thumbnailPath(artworkSrc(poster ?? item.poster)));
  const fanartUrl = $derived(artworkSrc(fanart ?? item.fanart));
  const showOriginal = $derived(
    !!originalTitle && originalTitle !== primaryTitle && originalTitle !== item.title,
  );
  const showSecondary = $derived(!!item.translated_title && item.translated_title !== item.title);
</script>

<header class="detail-hero" data-has-fanart={fanartUrl ? 'true' : 'false'}>
  {#if fanartUrl}
    <div class="hero-backdrop" aria-hidden="true">
      <ArtworkImage path={fanartUrl} alt="" fallback="" />
    </div>
  {/if}
  <div class="hero-inner">
    <div class="hero-poster">
      <ArtworkImage
        path={posterUrl}
        alt={tr('{0} poster', { 0: primaryTitle })}
        fallback={tr('No poster')}
      />
    </div>
    <div class="hero-meta">
      <div class="hero-title-row">
        <h2>{primaryTitle}</h2>
        {#if item.year}<span class="hero-year">({item.year})</span>{/if}
      </div>
      {#if showSecondary}
        <p class="hero-sub">{item.title}</p>
      {/if}
      {#if showOriginal}
        <p class="hero-sub">{tr('Original title:')} {originalTitle}</p>
      {/if}
      <div class="hero-badges">
        <span class="hero-pill">{item.monitored ? tr('Monitored') : tr('Unmonitored')}</span>
        <span class="hero-pill">
          {item.statistics.file_count} {tr('associated')} {item.statistics.file_count === 1 ? 'file' : 'files'}
        </span>
        {#if statusText}<span class="hero-pill">{statusText}</span>{/if}
        {#if networkOrStudio}<span class="hero-pill">{networkOrStudio}</span>{/if}
        {#if runtime}<span class="hero-pill">{runtime} {tr('min')}</span>{/if}
        {#if certification}<span class="hero-pill">{certification}</span>{/if}
        {#if genres.length}<span class="hero-pill">{genres.slice(0, 4).join(', ')}</span>{/if}
      </div>
      {#if statusSlot}
        <div class="hero-status">
          {@render statusSlot()}
        </div>
      {/if}
      <p class="hero-path">
        <span class="path">{item.path}</span>{' · '}<a class="hero-permalink" href={permalinkHash(item)}>{tr('Permalink')}</a>
      </p>
      {#if alternateTitles.length}
        <SeriesAlternateTitles titles={alternateTitles} inverted />
      {/if}
      <ExternalIdLinks {links} inverted />
      {#if toolbar}
        <div class="hero-toolbar" role="toolbar" aria-label={tr('Title actions')}>
          {@render toolbar()}
        </div>
      {/if}
    </div>
  </div>
</header>

<style>
  .detail-hero {
    --hero-ink: #ffffff;
    --hero-muted: #d6e4f0;
    --hero-link: #b8dcff;
    position: relative;
    overflow: hidden;
    border-radius: .5rem;
    border: 1px solid #3c5468;
    background: #192632;
    color: #f1f6fb;
    margin-bottom: 1rem;
  }
  .hero-backdrop {
    position: absolute;
    inset: 0;
    z-index: 0;
    opacity: .2;
    pointer-events: none;
  }
  .hero-backdrop :global(.artwork-fallback) { display: none; }
  .hero-inner {
    position: relative;
    z-index: 1;
    display: flex;
    gap: 1.15rem;
    padding: 1.15rem;
    align-items: flex-start;
    background: linear-gradient(95deg, rgba(20, 34, 48, 0.9) 0%, rgba(25, 38, 50, 0.78) 100%);
  }
  .hero-poster {
    flex: 0 0 7.5rem;
    width: 7.5rem;
    height: 11.25rem;
    border-radius: .35rem;
    overflow: hidden;
    border: 1px solid #536e86;
    background: #20374c;
  }
  .hero-poster :global(.artwork-fallback) {
    background: #20374c;
    color: #e6f0f8;
  }
  .hero-meta {
    flex: 1 1 0;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .hero-title-row {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: .45rem;
  }
  .hero-title-row h2 {
    margin: 0;
    font-size: 1.4rem;
    line-height: 1.25;
    color: var(--hero-ink, #ffffff);
  }
  .hero-year { color: var(--hero-muted, #d6e4f0); font-size: 1.05rem; font-weight: 500; }
  .hero-sub { margin: .2rem 0 0; color: var(--hero-muted, #d6e4f0); font-size: .9rem; }
  .hero-badges {
    display: flex;
    flex-wrap: wrap;
    gap: .35rem;
    margin-top: .55rem;
  }
  .hero-pill {
    display: inline-flex;
    align-items: center;
    padding: .15rem .5rem;
    border-radius: 999px;
    border: 1px solid #5c7a96;
    background: #223648;
    color: #edf4fb;
    font-size: .8rem;
  }
  .hero-status { margin-top: .45rem; color: inherit; }
  .hero-status :global(p) { margin: 0; color: inherit; }
  .hero-path {
    margin: .5rem 0 0;
    font-size: .88rem;
    color: var(--hero-muted, #d6e4f0);
  }
  .hero-permalink { color: var(--hero-link, #b8dcff); font-weight: 600; }
  .hero-toolbar {
    display: flex;
    flex-wrap: wrap;
    gap: .45rem;
    margin-top: .85rem;
  }
  .hero-toolbar :global(button:not(.primary)) {
    background: #223648;
    border-color: #71889b;
    color: #f1f6fb;
  }
  .hero-toolbar :global(button:not(.primary):hover:not(:disabled)) {
    background: #2e4b64;
    color: #ffffff;
  }
  @media (max-width: 600px) {
    .hero-inner { flex-direction: column; padding: .9rem; }
    .hero-poster { width: 6rem; height: 9rem; flex: 0 0 auto; }
  }
</style>
