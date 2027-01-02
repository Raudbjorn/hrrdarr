<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import type { MovieCollection } from '../../lib/api.generated';
  import { summarizeCollections } from '../../lib/collections-view';

  const tr = useTranslation();

  let {
    items,
    total,
  }: {
    items: readonly MovieCollection[];
    total: number;
  } = $props();

  const summary = $derived(summarizeCollections(items, total));
</script>

<section class="collections-footer" aria-label={tr('Collections summary')}>
  <div class="legend" aria-label={tr('Collection status summary')}>
    <span class="pill pill-monitored">{tr('Monitored')}: {summary.monitoredCollections}</span>
    <span class="pill pill-unmonitored">{tr('Unmonitored')}: {summary.unmonitoredCollections}</span>
    {#if summary.incompletePolicyCount > 0}
      <span class="pill pill-policy">{tr('Needs policy')}: {summary.incompletePolicyCount}</span>
    {/if}
    {#if summary.pendingSearches > 0}
      <span class="pill pill-pending">{tr('Pending searches')}: {summary.pendingSearches}</span>
    {/if}
  </div>

  <dl class="stats">
    <div>
      <dt>{tr('Collections')}</dt>
      <dd>{summary.totalCollections}</dd>
    </div>
    <div>
      <dt>{tr('Movies in library')}</dt>
      <dd>{summary.inLibraryMovies} / {summary.totalMovies}</dd>
    </div>
    <div>
      <dt>{tr('Missing movies')}</dt>
      <dd>{summary.missingMovies}</dd>
    </div>
    <div>
      <dt>{tr('Downloaded')}</dt>
      <dd>{summary.downloadedMovies}</dd>
    </div>
  </dl>

  {#if summary.totalCollections > summary.visibleCollections}
    <p class="note">
      {tr('Movie and status breakdown reflects the {0} collections on this page.', {
        0: String(summary.visibleCollections),
      })}
    </p>
  {/if}
</section>

<style>
  .collections-footer {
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
  .pill-policy { background: #fef3c7; color: #78350f; border-color: #fcd34d; }
  .pill-pending { background: #e0f2fe; color: #0c4a6e; border-color: #7dd3fc; }
  .stats {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem 1.25rem;
    margin: 0;
  }
  .stats div { min-width: 6rem; }
  .stats dt { font-size: 0.78rem; color: var(--muted, #485f72); font-weight: 600; }
  .stats dd { margin: 0; font-size: 1rem; font-weight: 700; font-variant-numeric: tabular-nums; }
  .note { margin: 0; font-size: 0.82rem; color: var(--muted, #485f72); }
  :global(html[data-theme='dark']) .collections-footer { background: #13202c; border-color: #495d6f; }
  :global(html[data-theme='dark']) .pill-monitored { background: #193826; color: #e8f8ee; border-color: #5ab87c; }
  :global(html[data-theme='dark']) .pill-unmonitored { background: #29323b; color: #e2eaf0; border-color: #6b7b8c; }
  :global(html[data-theme='dark']) .pill-policy { background: #422e14; color: #fef0d9; border-color: #f7be6d; }
  :global(html[data-theme='dark']) .pill-pending { background: #163649; color: #e0f4ff; border-color: #6bc4f0; }
</style>
