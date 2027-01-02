<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import type { LibraryFilterPreset, LibraryPage, LibrarySavedFilter, LibraryTotals, MediaDomain } from '../../lib/api.generated';
  import { libraryTotals } from '../../lib/api';
  import { formatBytes } from '../../lib/backup-view';
  import { presetLabel, summarizeFromPage, summarizeFromTotals } from '../../lib/library-index-state';

  const tr = useTranslation();

  let {
    domain,
    page,
    query,
    preset,
    savedFilter,
    refreshNonce = 0,
  }: {
    domain: MediaDomain;
    page: LibraryPage;
    query: string;
    preset: LibraryFilterPreset;
    savedFilter: LibrarySavedFilter | null;
    refreshNonce?: number;
  } = $props();

  let totals = $state<LibraryTotals | null>(null);
  let loadSeq = 0;

  $effect(() => {
    const scope = domain;
    const q = query;
    const activePreset = preset;
    const saved = savedFilter;
    // Re-read totals whenever page contents or refreshNonce update.
    void page.total;
    void refreshNonce;
    const seq = ++loadSeq;
    let aborted = false;
    void libraryTotals(scope, {
      q: q || undefined,
      preset: activePreset !== 'all' ? activePreset : undefined,
      saved_filter: saved?.id,
      filter_revision: saved?.revision,
    }).then(result => {
      if (aborted || seq !== loadSeq) return;
      totals = result.ok && result.data.media_type === scope ? result.data : null;
    });
    return () => {
      aborted = true;
    };
  });

  const summary = $derived(
    totals ? summarizeFromTotals(domain, totals) : summarizeFromPage(domain, page),
  );
  const filtered = $derived(Boolean(query || preset !== 'all' || savedFilter));
  const titleNoun = $derived(domain === 'tv' ? tr('Series') : tr('Movies'));
</script>

<section class="index-footer" aria-label={tr('Library summary')}>
  <div class="legend" aria-label={tr('Status legend')}>
    <span class="pill pill-monitored">{tr('Monitored')}: {summary.monitored}</span>
    <span class="pill pill-unmonitored">{tr('Unmonitored')}: {summary.unmonitored}</span>
    {#if domain === 'tv' && summary.continuing !== null}
      <span class="pill pill-continuing">{tr('Continuing')}: {summary.continuing}</span>
    {/if}
    {#if domain === 'tv' && summary.ended !== null}
      <span class="pill pill-ended">{tr('Ended')}: {summary.ended}</span>
    {/if}
    {#if domain === 'tv' && summary.episodesMissing !== null}
      <span class="pill pill-missing">{tr('Missing episodes')}: {summary.episodesMissing}</span>
    {/if}
  </div>

  <dl class="stats">
    <div>
      <dt>{titleNoun}</dt>
      <dd>{summary.titles}</dd>
    </div>
    {#if domain === 'tv' && summary.episodesTotal !== null}
      <div>
        <dt>{tr('Episodes')}</dt>
        <dd>{summary.episodesDownloaded ?? 0} / {summary.episodesTotal}</dd>
      </div>
    {/if}
    <div>
      <dt>{tr('Files')}</dt>
      <dd>{summary.files}</dd>
    </div>
    <div>
      <dt>{tr('Total size')}</dt>
      <dd>{summary.bytes === null ? tr('Unknown') : formatBytes(summary.bytes)}</dd>
    </div>
  </dl>

  {#if filtered}
    <p class="filter-note">
      {tr('Filtered summary')}
      {#if preset !== 'all'} · {tr(presetLabel(domain, preset))}{/if}
      {#if savedFilter} · {savedFilter.label}{/if}
      {#if query} · “{query}”{/if}
    </p>
  {/if}
  {#if !summary.exact}
    <p class="filter-note">{tr('Counts reflect the visible page when server totals are unavailable.')}</p>
  {/if}
</section>

<style>
  .index-footer {
    margin-top: 1rem;
    padding: 0.75rem 0.9rem;
    border: 1px solid #cbd5de;
    border-radius: 6px;
    background: #f8fafc;
    display: grid;
    gap: 0.6rem;
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 0.4rem;
  }
  .pill {
    display: inline-block;
    padding: 0.15rem 0.55rem;
    border-radius: 999px;
    font-size: 0.82rem;
    font-weight: 600;
    border: 1px solid transparent;
  }
  .pill-monitored { background: #e1f3e8; color: #14532d; border-color: #86c99b; }
  .pill-unmonitored { background: #edf1f5; color: #334155; border-color: #cbd5e1; }
  .pill-continuing { background: #e0f2fe; color: #0c4a6e; border-color: #7dd3fc; }
  .pill-ended { background: #f3e8ff; color: #4c1d95; border-color: #d8b4fe; }
  .pill-missing { background: #fee2e2; color: #7f1d1d; border-color: #fca5a5; }
  .stats {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem 1.25rem;
    margin: 0;
  }
  .stats div {
    min-width: 5.5rem;
  }
  .stats dt {
    font-size: 0.78rem;
    color: var(--muted, #485f72);
    font-weight: 600;
  }
  .stats dd {
    margin: 0;
    font-size: 1rem;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
  }
  .filter-note {
    margin: 0;
    font-size: 0.82rem;
    color: var(--muted, #485f72);
  }
  :global(html[data-theme='dark']) .index-footer {
    background: #13202c;
    border-color: #495d6f;
  }
  :global(html[data-theme='dark']) .pill-monitored { background: #193826; color: #e8f8ee; border-color: #5ab87c; }
  :global(html[data-theme='dark']) .pill-unmonitored { background: #29323b; color: #e2eaf0; border-color: #6b7b8c; }
  :global(html[data-theme='dark']) .pill-continuing { background: #163649; color: #e0f4ff; border-color: #6bc4f0; }
  :global(html[data-theme='dark']) .pill-ended { background: #34204c; color: #f2e8ff; border-color: #c29dff; }
  :global(html[data-theme='dark']) .pill-missing { background: #462023; color: #fde8e7; border-color: #f58a85; }
</style>
