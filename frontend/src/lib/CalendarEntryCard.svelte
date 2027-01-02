<script lang="ts">
  import { useTranslation } from './i18n';
  import ArtworkImage from './ArtworkImage.svelte';
  import { artworkPath, thumbnailPath } from './artwork';
  import { hashFor, libraryHash } from './routes';
  import type { MediaDomain } from './api.generated';
  import type { CalendarItem } from './calendar-view';
  import {
    groupSemanticStatus,
    SEMANTIC_STATUS_MARK,
    semanticStatusOf,
    type CalendarDisplayEntry,
    type CalendarDisplayOptions,
  } from './calendar-options';

  const tr = useTranslation();

  let {
    entry,
    compact = false,
    link = false,
    displayOptions,
    colorImpairedDomains = [],
    queuedIds = [],
    activeSearchIds = [],
    onsearch,
    onepisode,
  }: {
    entry: CalendarDisplayEntry;
    compact?: boolean;
    link?: boolean;
    displayOptions: CalendarDisplayOptions;
    colorImpairedDomains?: MediaDomain[];
    queuedIds?: readonly number[];
    activeSearchIds?: readonly number[];
    onsearch: (key: string, button: HTMLButtonElement) => void;
    onepisode?: (item: CalendarItem, button: HTMLButtonElement) => void;
  } = $props();

  let expanded = $state(false);

  function coverFor(item: CalendarItem): string | null {
    if (!displayOptions.showCoverArt) return null;
    return item.domain === 'tv'
      ? thumbnailPath(artworkPath('series', item.tvdbId, 'poster'))
      : thumbnailPath(artworkPath('movie', item.tmdbId, 'poster'));
  }

  function fallbackInitials(title: string): string {
    const words = title.trim().split(/\s+/).filter(Boolean);
    return (words.slice(0, 2).map((w) => w[0]).join('') || '?').toUpperCase();
  }
</script>

{#snippet iconBadges(item: CalendarItem, isCompact: boolean)}
  {@const showCutoff = displayOptions.showCutoffUnmetIcon && item.cutoffUnmet}
  {@const showFinale = displayOptions.showFinaleIcon && item.finaleType !== null}
  {@const showPremiere = displayOptions.showFinaleIcon && item.isPremiere}
  {@const showSpecial = displayOptions.showSpecialIcon && item.isSpecial}
  {#if showCutoff || showFinale || showPremiere || showSpecial}
    <span class="icons">
      {#if showCutoff}
        <span class="badge-icon icon-cutoff" title={tr('Cutoff unmet')}>
          <span aria-hidden="true">▲</span>
          <span class:sr-only={isCompact}>{tr('Cutoff unmet')}</span>
        </span>
      {/if}
      {#if showPremiere}
        <span class="badge-icon icon-premiere" title={tr('Season premiere')}>
          <span aria-hidden="true">★</span>
          <span class:sr-only={isCompact}>{tr('Premiere')}</span>
        </span>
      {/if}
      {#if showFinale}
        <span class="badge-icon icon-finale" title={tr('Finale')}>
          <span aria-hidden="true">⚑</span>
          <span class:sr-only={isCompact}>{tr('Finale')}</span>
        </span>
      {/if}
      {#if showSpecial}
        <span class="badge-icon icon-special" title={tr('Special episode')}>
          <span aria-hidden="true">✦</span>
          <span class:sr-only={isCompact}>{tr('Special')}</span>
        </span>
      {/if}
    </span>
  {/if}
{/snippet}

{#snippet singleItem(item: CalendarItem, isCompact: boolean, showLinks: boolean)}
  {@const queued = queuedIds.includes(item.targetId)}
  {@const searching = activeSearchIds.includes(item.targetId)}
  {@const semStatus = semanticStatusOf(item, queued)}
  {@const enhanced = colorImpairedDomains.includes(item.domain)}
  {@const cover = coverFor(item)}
  <li
    class:enhanced={enhanced}
    class:full-color={displayOptions.fullColorEvents}
    class={`entry ${item.domain} ${item.releaseType ? `type-${item.releaseType}` : ''} status-${item.status} sem-${semStatus}`}
    data-semantic-status={semStatus}
  >
    {#if displayOptions.showCoverArt}
      <span class="cover-thumb" aria-hidden="true">
        <ArtworkImage path={cover} alt="" fallback={fallbackInitials(item.title)} />
      </span>
    {/if}
    <div class="entry-body">
      <div class="entry-head">
        <span class="when">{item.time ?? tr('All day')}</span>
        <span class="name">
          {#if showLinks}
            <a href={libraryHash(item.domain, item.libraryId)}>{item.title}</a>
          {:else}
            {item.title}
          {/if}
        </span>
      </div>
      {#if displayOptions.showEpisodeInfo}
        <span class="detail">
          {item.detail}{#if item.marker} · <strong>{item.marker}</strong>{/if}
        </span>
        {#if !isCompact && item.overview}
          <span class="overview">{item.overview}</span>
        {/if}
        {#if !isCompact && (item.network || item.studio)}
          <span class="source-meta">{item.network ?? item.studio}</span>
        {/if}
      {/if}
      {@render iconBadges(item, isCompact)}
      <span class="status">
        <span aria-hidden="true">{SEMANTIC_STATUS_MARK[semStatus]}</span>
        <span class:sr-only={isCompact && !enhanced}>{item.statusLabel}</span>
      </span>
      {#if queued || searching}
        <a class="queue" href={hashFor('activity')}>
          {queued ? tr('In download queue') : tr('Search in progress')}
        </a>
      {/if}
      {#if showLinks}
        <div class="entry-actions">
          {#if item.domain === 'tv' && onepisode}
            <button
              class="ep-btn"
              type="button"
              onclick={(e) => onepisode(item, e.currentTarget)}
            >{tr('Episode details')}</button>
          {/if}
          <button
            class="search"
            type="button"
            aria-label={tr('Search releases for {0} · {1}', { 0: item.title, 1: item.detail })}
            onclick={(e) => onsearch(item.key, e.currentTarget)}
          >{tr('Search releases')}</button>
        </div>
      {/if}
    </div>
  </li>
{/snippet}

{#if entry.kind === 'single'}
  {@render singleItem(entry.item, compact, link)}
{:else}
  {@const first = entry.items[0]}
  {@const groupStatus = groupSemanticStatus(entry.items, queuedIds)}
  {@const enhanced = colorImpairedDomains.includes('tv')}
  {@const cover = coverFor(first)}
  <li
    class:enhanced={enhanced}
    class:full-color={displayOptions.fullColorEvents}
    class={`entry tv collapsed sem-${groupStatus}`}
    data-semantic-status={groupStatus}
    data-collapsed-count={entry.items.length}
  >
    {#if displayOptions.showCoverArt}
      <span class="cover-thumb" aria-hidden="true">
        <ArtworkImage path={cover} alt="" fallback={fallbackInitials(entry.seriesTitle)} />
      </span>
    {/if}
    <div class="entry-body">
      <div class="entry-head">
        <span class="when">{entry.time ?? tr('All day')}</span>
        <span class="name">
          {#if link}
            <a href={libraryHash('tv', entry.seriesId)}>{entry.seriesTitle}</a>
          {:else}
            {entry.seriesTitle}
          {/if}
        </span>
      </div>
      {#if displayOptions.showEpisodeInfo}
        <span class="detail">{entry.rangeLabel}</span>
      {/if}
      <span class="status">
        <span aria-hidden="true">{SEMANTIC_STATUS_MARK[groupStatus]}</span>
        <span class:sr-only={compact && !enhanced}>{entry.items.length} {tr('episodes')}</span>
      </span>
      <button
        type="button"
        class="toggle-group"
        aria-expanded={expanded}
        onclick={() => { expanded = !expanded; }}
      >{expanded ? tr('Hide episodes') : tr('Show {0} episodes', { 0: entry.items.length })}</button>
      {#if expanded}
        <ul class="collapsed-children" aria-label={tr('{0} collapsed episodes', { 0: entry.seriesTitle })}>
          {#each entry.items as child (child.key)}
            {@render singleItem(child, compact, link)}
          {/each}
        </ul>
      {/if}
    </div>
  </li>
{/if}

<style>
  .entry {
    display: flex;
    gap: .45rem;
    align-items: flex-start;
    font-size: .8rem;
    border-left: 4px solid #1d5ba8;
    background: #e8f1fb;
    color: #15212b;
    padding: .2rem .35rem;
    margin-bottom: .25rem;
    border-radius: .15rem;
    overflow-wrap: anywhere;
  }
  .entry-body { display: flex; flex-direction: column; gap: .15rem; min-width: 0; flex: 1 1 auto; }
  .entry-head { display: flex; flex-wrap: wrap; gap: .25rem .4rem; align-items: baseline; }
  .entry .name { font-weight: 600; }
  .entry .when { font-variant-numeric: tabular-nums; font-size: .78rem; }
  .entry a { color: var(--cal-link, var(--link, #11427d)); }
  .entry .overview { font-size: .82rem; color: var(--cal-meta, var(--muted, #334155)); }
  .entry .source-meta { font-size: .76rem; color: var(--cal-meta, var(--muted, #475569)); }
  .cover-thumb {
    flex: none;
    width: 2.25rem;
    height: 3.25rem;
    border-radius: .2rem;
    overflow: hidden;
    background: #dce3e9;
  }

  /* Semantic status palette (WCAG AA compliant in light mode) */
  .entry.sem-downloaded { border-left-color: #1b7a3d; background: #e7f6ec; color: #122b1b; }
  .entry.sem-missing { border-left-color: #b42318; background: #fdecec; color: #361212; }
  .entry.sem-queued { border-left-color: #6b2fb3; background: #f3ebfc; color: #261242; }
  .entry.sem-airing { border-left-color: #a15500; background: #fef4e2; color: #3b2005; }
  .entry.sem-unaired { border-left-color: #1d5ba8; background: #e8f1fb; color: #132842; }
  .entry.sem-continuing { border-left-color: #0e6b74; background: #e5f6f8; color: #0c3136; }
  .entry.sem-unmonitored { border-left-color: #52606d; border-left-style: dashed; background: #f1f4f7; color: #273444; }

  /* Full-color semantic palette (>= 7:1 white text contrast) */
  .entry.full-color { --link: #fff; --cal-link: #fff; --cal-meta: #f1f5f9; }
  .entry.full-color a { text-decoration: underline; }
  .entry.full-color.sem-downloaded { background: #166534; border-left-color: #0f4c26; color: #fff; }
  .entry.full-color.sem-missing { background: #991b1b; border-left-color: #6e1212; color: #fff; }
  .entry.full-color.sem-queued { background: #5b21a6; border-left-color: #3f1475; color: #fff; }
  .entry.full-color.sem-airing { background: #92400e; border-left-color: #6b2d09; color: #fff; }
  .entry.full-color.sem-unaired { background: #1d4f91; border-left-color: #133666; color: #fff; }
  .entry.full-color.sem-continuing { background: #0f5b63; border-left-color: #093b40; color: #fff; }
  .entry.full-color.sem-unmonitored { background: #475569; border-left-color: #334155; color: #fff; }
  .entry.full-color button { background: #fff; color: #15212b; border: 1px solid #cbd5de; }

  /* Color-impaired enhanced indicators */
  .entry.enhanced { border-left-width: 6px; outline: 1px solid currentColor; outline-offset: -1px; }
  .entry.enhanced.type-in_cinemas { border-left-style: double; }
  .entry.enhanced.type-digital { border-left-style: dashed; }
  .entry.enhanced.type-physical { border-left-style: dotted; }
  .entry.enhanced.sem-missing { border-left-style: double; }
  .entry.enhanced.sem-queued { border-left-style: dotted; }
  .entry.enhanced .status { font-weight: 700; }

  .icons { display: flex; flex-wrap: wrap; gap: .25rem; }
  .badge-icon {
    display: inline-flex;
    align-items: center;
    gap: .2rem;
    font-size: .74rem;
    font-weight: 700;
    padding: .05rem .3rem;
    border-radius: .2rem;
    border: 1px solid currentColor;
  }
  .icon-cutoff { color: #8c4800; background: #fff7e8; }
  .icon-premiere { color: #144d8f; background: #eef5fd; }
  .icon-finale { color: #85183b; background: #fdf0f3; }
  .icon-special { color: #541d99; background: #f5effe; }
  .entry.full-color .badge-icon { background: #fff; }

  .entry-actions { display: flex; flex-wrap: wrap; gap: .35rem; margin-top: .2rem; }
  .queue { align-self: flex-start; font-weight: 600; margin-top: .15rem; }
  .toggle-group { align-self: flex-start; font-size: .78rem; padding: .15rem .45rem; margin-top: .15rem; }
  .collapsed-children { list-style: none; padding: 0; margin: .35rem 0 0; }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    padding: 0;
    margin: -1px;
    overflow: hidden;
    clip: rect(0, 0, 0, 0);
    white-space: nowrap;
    border: 0;
  }

  /* Dark theme semantic surfaces (WCAG AA compliant) */
  :global(html[data-theme="dark"]) .entry.sem-downloaded { background: #193826; border-left-color: #7ce09d; color: #e8f8ee; }
  :global(html[data-theme="dark"]) .entry.sem-missing { background: #462023; border-left-color: #ff9b96; color: #fde8e7; }
  :global(html[data-theme="dark"]) .entry.sem-queued { background: #34204c; border-left-color: #d7b8ff; color: #f2e8ff; }
  :global(html[data-theme="dark"]) .entry.sem-airing { background: #422e14; border-left-color: #f7be6d; color: #fef0d9; }
  :global(html[data-theme="dark"]) .entry.sem-unaired { background: #1d3550; border-left-color: #8bc4ff; color: #e6f2ff; }
  :global(html[data-theme="dark"]) .entry.sem-continuing { background: #16363b; border-left-color: #7fdbe4; color: #e1f8fa; }
  :global(html[data-theme="dark"]) .entry.sem-unmonitored { background: #29323b; border-left-color: #aebbc7; color: #e2eaf0; }
  :global(html[data-theme="dark"]) .entry { --cal-meta: #cfdce8; }
  :global(html[data-theme="dark"]) .entry.full-color { --link: #fff; --cal-link: #fff; --cal-meta: #f1f5f9; }
  :global(html[data-theme="dark"]) .entry.full-color.sem-downloaded { background: #166534; border-left-color: #7ce09d; color: #fff; }
  :global(html[data-theme="dark"]) .entry.full-color.sem-missing { background: #991b1b; border-left-color: #ff9b96; color: #fff; }
  :global(html[data-theme="dark"]) .entry.full-color.sem-queued { background: #5b21a6; border-left-color: #d7b8ff; color: #fff; }
  :global(html[data-theme="dark"]) .entry.full-color.sem-airing { background: #92400e; border-left-color: #f7be6d; color: #fff; }
  :global(html[data-theme="dark"]) .entry.full-color.sem-unaired { background: #1d4f91; border-left-color: #8bc4ff; color: #fff; }
  :global(html[data-theme="dark"]) .entry.full-color.sem-continuing { background: #0f5b63; border-left-color: #7fdbe4; color: #fff; }
  :global(html[data-theme="dark"]) .entry.full-color.sem-unmonitored { background: #475569; border-left-color: #cbd5e1; color: #fff; }
  :global(html[data-theme="dark"]) .entry.full-color button { background: #101a24; color: #fff; border-color: #94a3b8; }
  :global(html[data-theme="dark"]) .icon-cutoff { color: #f7be6d; background: #3b2710; }
  :global(html[data-theme="dark"]) .icon-premiere { color: #8bc4ff; background: #172b42; }
  :global(html[data-theme="dark"]) .icon-finale { color: #ffacc3; background: #421928; }
  :global(html[data-theme="dark"]) .icon-special { color: #d7b8ff; background: #2c1a42; }
  :global(html[data-theme="dark"]) .entry.full-color .badge-icon { background: #101a24; }
</style>
