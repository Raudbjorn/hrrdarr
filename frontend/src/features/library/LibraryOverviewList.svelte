<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import type { LibraryItem, LibrarySort, MediaDomain } from '../../lib/api.generated';
  import { fileBlob, installedFiles } from '../../lib/api';
  import { formatBytes } from '../../lib/backup-view';
  import { libraryHash } from '../../lib/routes';
  import {
    libraryItemProgress,
    sortTitleBucket,
    type LibraryViewOptions,
  } from '../../lib/library-index-state';

  const tr = useTranslation();

  let {
    domain,
    items,
    selected,
    checked,
    locked,
    options,
    collectionLabel,
    ontoggle,
  }: {
    domain: MediaDomain;
    items: LibraryItem[];
    selected: number | undefined;
    checked: number[];
    locked: boolean;
    options: LibraryViewOptions;
    collectionLabel: string;
    ontoggle: (item: LibraryItem) => void;
  } = $props();

  function poster(node: HTMLImageElement, path: string) {
    if (!installedFiles()) {
      node.src = path;
      return;
    }
    const abort = new AbortController();
    let url: string | undefined;
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return;
      observer.disconnect();
      void fileBlob(path, abort.signal).then(file => {
        if (abort.signal.aborted) return;
        if (!file?.type.startsWith('image/')) {
          node.hidden = true;
          return;
        }
        url = URL.createObjectURL(file);
        node.src = url;
      });
    });
    observer.observe(node);
    return {
      destroy() {
        observer.disconnect();
        abort.abort();
        if (url) URL.revokeObjectURL(url);
      },
    };
  }

  function colValue(item: LibraryItem, key: LibrarySort): string | null {
    const value = item.columns?.[key];
    return value && value.trim() ? value.trim() : null;
  }

  function formatStatus(raw: string | null): string | null {
    if (!raw) return null;
    const normalized = raw.replaceAll('_', ' ');
    return normalized.charAt(0).toUpperCase() + normalized.slice(1);
  }
</script>

<ul class="overview-list size-{options.overviewSize}" aria-label={tr(collectionLabel)}>
  {#each items as item (item.id)}
    {@const displayTitle = item.translated_title ?? item.title}
    {@const progress = libraryItemProgress(item)}
    {@const statusText = formatStatus(colValue(item, 'status'))}
    {@const orgText = colValue(item, domain === 'tv' ? 'network' : 'studio')}
    {@const ratingText = colValue(item, 'rating')}
    {@const genresText = colValue(item, 'genres')}
    {@const seasonsText = domain === 'tv' ? colValue(item, 'seasons') : null}
    <li class="overview-card" data-jump-letter={sortTitleBucket(displayTitle)} data-item-id={item.id}>
      <div class="check-col">
        <input
          type="checkbox"
          disabled={locked}
          value={item.id}
          checked={checked.includes(item.id)}
          onchange={() => ontoggle(item)}
          aria-label={tr('Select {0}', { 0: displayTitle })}
        />
      </div>

      <a
        class="poster-link"
        href={libraryHash(domain, item.id)}
        tabindex="-1"
        aria-hidden="true"
      >
        <span class="cover">
          {displayTitle.slice(0, 2).toUpperCase()}
          {#if item.poster?.startsWith('/api/v1/')}
            {#key item.poster}
              <img
                use:poster={item.poster}
                loading="lazy"
                alt=""
                onerror={event => event.currentTarget.setAttribute('hidden', '')}
              />
            {/key}
          {/if}
        </span>
      </a>

      <div class="body">
        <div class="head-row">
          <a
            class="title-link"
            href={libraryHash(domain, item.id)}
            aria-current={selected === item.id ? 'true' : undefined}
          >
            <span class="name">{displayTitle}</span>
            {#if item.year}<span class="year">({item.year})</span>{/if}
          </a>
          <div class="badges">
            {#if options.showMonitoring}
              <span class="badge" class:badge-monitored={item.monitored} class:badge-unmonitored={!item.monitored}>
                {item.monitored ? tr('Monitored') : tr('Unmonitored')}
              </span>
            {/if}
            {#if options.showStatus && statusText}
              <span class="badge badge-status">{statusText}</span>
            {/if}
          </div>
        </div>

        {#if options.showOverviewText && item.overview}
          <p class="overview-text">{item.overview}</p>
        {/if}

        <div class="meta-row">
          {#if options.showNetworkOrStudio && orgText}
            <span><strong>{domain === 'tv' ? tr('Network') : tr('Studio')}:</strong> {orgText}</span>
          {/if}
          {#if options.showProfile}
            <span><strong>{tr('Profile')}:</strong> {item.settings.profile_name ?? tr('No profile')}</span>
          {/if}
          {#if options.showSize}
            <span><strong>{tr('Size')}:</strong> {item.statistics.size_on_disk === null ? tr('Size unknown') : formatBytes(item.statistics.size_on_disk)}</span>
          {/if}
          {#if options.showRuntime && item.runtime}
            <span><strong>{tr('Runtime')}:</strong> {item.runtime} {tr('min')}</span>
          {/if}
          {#if options.showRating && ratingText}
            <span><strong>{tr('Rating')}:</strong> {ratingText}</span>
          {/if}
          {#if domain === 'tv' && options.showProgress && seasonsText}
            <span><strong>{tr('Seasons')}:</strong> {seasonsText}</span>
          {/if}
          {#if options.showGenres && genresText}
            <span><strong>{tr('Genres')}:</strong> {genresText}</span>
          {/if}
        </div>

        {#if options.showProgress}
          <div class="progress-row">
            <progress
              max="100"
              value={progress.percent}
              class="bar bar-{progress.tone}"
              aria-label={tr('{0} progress', { 0: displayTitle })}
            >{progress.percent}%</progress>
            <span class="progress-text">{progress.label}</span>
          </div>
        {/if}

        {#if options.showPath}
          <p class="item-path"><code>{item.path}</code></p>
        {/if}
      </div>
    </li>
  {/each}
</ul>

<style>
  .overview-list {
    list-style: none;
    padding: 0;
    margin: 0.75rem 0 0;
    display: grid;
    gap: 0.75rem;
  }
  .overview-card {
    display: grid;
    grid-template-columns: auto auto minmax(0, 1fr);
    gap: 0.75rem;
    align-items: start;
    padding: 0.75rem;
    border: 1px solid #cbd5de;
    border-radius: 6px;
    background: #fff;
  }
  .check-col {
    padding-top: 0.2rem;
  }
  .check-col input[type='checkbox'] {
    width: 1.25rem;
    height: 1.25rem;
  }
  .poster-link {
    display: block;
    text-decoration: none;
  }
  .cover {
    position: relative;
    display: grid;
    place-items: center;
    aspect-ratio: 2 / 3;
    width: 4.5rem;
    background: #e4edf5;
    color: #275475;
    font-size: 1.25rem;
    font-weight: 700;
    border-radius: 4px;
    overflow: hidden;
  }
  .size-small .cover { width: 3.5rem; font-size: 1rem; }
  .size-large .cover { width: 6rem; font-size: 1.6rem; }
  .cover img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .body {
    min-width: 0;
    display: grid;
    gap: 0.4rem;
  }
  .head-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 0.4rem 0.75rem;
  }
  .title-link {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0.35rem;
    text-decoration: none;
    color: var(--link, #164f95);
    padding: 0.15rem 0.3rem;
    border-radius: 4px;
  }
  .title-link:hover .name {
    text-decoration: underline;
  }
  .title-link[aria-current='true'] {
    background: #e0ebfb;
    color: #173f79;
  }
  .name {
    font-size: 1.05rem;
    font-weight: 700;
    overflow-wrap: anywhere;
  }
  .year {
    font-size: 0.9rem;
    color: var(--muted, #485f72);
  }
  .badges {
    display: flex;
    flex-wrap: wrap;
    gap: 0.3rem;
  }
  .badge {
    font-size: 0.78rem;
    font-weight: 600;
    padding: 0.1rem 0.45rem;
    border-radius: 999px;
    border: 1px solid transparent;
  }
  .badge-monitored { background: #e1f3e8; color: #14532d; border-color: #86c99b; }
  .badge-unmonitored { background: #edf1f5; color: #334155; border-color: #cbd5e1; }
  .badge-status { background: #e0f2fe; color: #0c4a6e; border-color: #7dd3fc; }
  .overview-text {
    margin: 0;
    font-size: 0.9rem;
    line-height: 1.45;
    display: -webkit-box;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .meta-row {
    display: flex;
    flex-wrap: wrap;
    gap: 0.35rem 0.85rem;
    font-size: 0.85rem;
    color: var(--muted, #485f72);
  }
  .progress-row {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    flex-wrap: wrap;
  }
  .bar {
    width: min(12rem, 100%);
    height: 0.65rem;
  }
  .progress-text {
    font-size: 0.82rem;
    font-weight: 600;
  }
  .item-path {
    margin: 0;
    font-size: 0.8rem;
    color: var(--muted, #485f72);
    overflow-wrap: anywhere;
  }
  :global(html[data-theme='dark']) .overview-card {
    background: #192632;
    border-color: #495d6f;
  }
  :global(html[data-theme='dark']) .badge-monitored { background: #193826; color: #e8f8ee; border-color: #5ab87c; }
  :global(html[data-theme='dark']) .badge-unmonitored { background: #29323b; color: #e2eaf0; border-color: #6b7b8c; }
  :global(html[data-theme='dark']) .badge-status { background: #163649; color: #e0f4ff; border-color: #6bc4f0; }
  :global(html[data-theme='dark']) .title-link[aria-current='true'] {
    background: #285782;
    color: #fff;
  }
  @media (max-width: 520px) {
    .overview-card {
      grid-template-columns: auto minmax(0, 1fr);
    }
    .poster-link {
      display: none;
    }
  }
</style>
