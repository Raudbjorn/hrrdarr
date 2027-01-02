<script lang="ts" generics="T extends ReleaseOffer">
  import { useTranslation } from './i18n';
  import type { Snippet } from 'svelte';
  import type { MediaDomain, NamedHistoryEvent } from './api.generated';
  import { columns, compareOffers, type Column } from './release-order';
  import { formatInstant, formatSeconds } from './instant';
  import { scrollable } from './scrollable';
  import { formatBytes } from './backup-view';
  import { releaseReason } from './release-reasons';
  import { receiptHash } from './routes';
  import ReleaseCustomFilters from './ReleaseCustomFilters.svelte';
  import {
    decodeIndexerFlags,
    indexerFlagCatalog,
    matchReleaseHistory,
    matchesReleaseFilters,
    protocolLabel,
    releaseLanguages,
    resolveReleaseProtocol,
    type CustomReleaseRule,
    type ReleaseFilterState,
    type ReleaseOffer,
  } from './release-filters';

  function age(published: string) {
    const minutes = Math.floor((Date.now() - Date.parse(published)) / 60000);
    if (!Number.isFinite(minutes)) return 'Publication date unknown';
    if (minutes < 0) return `Published ${formatInstant(published)}`;
    if (minutes < 60) return `${minutes} min ago`;
    if (minutes < 1440) return `${Math.floor(minutes / 60)} h ago`;
    return `${Math.floor(minutes / 1440)} d ago`;
  }

  const tr = useTranslation();

  let {
    items,
    domain,
    formats,
    history = [],
    historyLoaded = true,
    historyComplete = true,
    historyTotal = 0,
    historyError = '',
    children,
  }: {
    items: T[];
    domain?: MediaDomain;
    formats?: ReadonlyMap<number, string>;
    history?: readonly NamedHistoryEvent[];
    historyLoaded?: boolean;
    historyComplete?: boolean;
    historyTotal?: number;
    historyError?: string;
    children: Snippet<[T]>;
  } = $props();

  let column = $state<Column>('Best match');
  let reverse = $state(false);
  let offset = $state(0);
  let term = $state('');
  let disposition = $state<ReleaseFilterState['disposition']>('');
  let protocolFilter = $state<ReleaseFilterState['protocol']>('');
  let languageFilter = $state('');
  let flagFilter = $state('');
  let historyFilter = $state<ReleaseFilterState['history']>('');
  let customMatch = $state<'all' | 'any'>('all');
  let customRules = $state<CustomReleaseRule[]>([]);
  let openRejectionKey = $state<string | null>(null);

  const availableLanguages = $derived.by(() => {
    const seen = new Map<string, string>();
    for (const item of items) {
      for (const lang of releaseLanguages(item)) {
        const key = lang.toLowerCase();
        if (!seen.has(key)) seen.set(key, lang);
      }
    }
    return [...seen.values()].sort((a, b) => a.localeCompare(b));
  });

  const availableFlags = $derived.by(() => {
    const seen = new Map<string, string>();
    for (const [, label] of indexerFlagCatalog(domain)) {
      seen.set(label.toLowerCase(), label);
    }
    for (const item of items) {
      for (const label of decodeIndexerFlags(item.decision.indexer_flags, domain)) {
        const key = label.toLowerCase();
        if (!seen.has(key)) seen.set(key, label);
      }
    }
    return [...seen.values()];
  });

  const filterState = $derived<ReleaseFilterState>({
    query: term,
    disposition,
    protocol: protocolFilter,
    language: languageFilter,
    indexerFlag: flagFilter,
    history: historyFilter,
    customMatch,
    customRules,
  });

  const sorted = $derived.by(() => {
    const ctx = { domain, history };
    return items
      .filter(item => {
        const hist = matchReleaseHistory(item.metadata.title, history);
        return matchesReleaseFilters(item, filterState, domain, hist, formats);
      })
      .sort((a, b) => compareOffers(a, b, column, ctx) * (reverse ? -1 : 1));
  });

  const start = $derived(offset < sorted.length ? offset : 0);

  const ASCENDING_DEFAULT_COLUMNS: ReadonlySet<Column> = new Set([
    'Title',
    'Protocol',
    'Languages',
    'Indexer',
    'Age',
    'Rejections',
  ]);

  function sort(name: Column) {
    reverse = column === name && !reverse;
    column = name;
    offset = 0;
  }

  function direction(name: Column) {
    if (column !== name) return 'none';
    return ASCENDING_DEFAULT_COLUMNS.has(name) !== reverse ? 'ascending' : 'descending';
  }

  function itemKey(item: T, index: number): string {
    return 'id' in item && typeof item.id === 'string'
      ? item.id
      : `${item.indexer}:${item.metadata.title ?? 'untitled'}:${index}`;
  }

  function popoverKeydown(event: KeyboardEvent) {
    if (event.key === 'Escape' && openRejectionKey !== null) {
      event.stopPropagation();
      openRejectionKey = null;
    }
  }
</script>

{#if items.length}
  <div class="filters" role="search" aria-label={tr('Release filters')}>
    <label>
      {tr('Filter releases')}
      <input
        type="search"
        bind:value={term}
        oninput={() => { offset = 0; }}
        placeholder={tr('Title, indexer, quality, language or reason')}
      />
    </label>
    <label>
      {tr('Decision')}
      <select aria-label={tr('Decision')} bind:value={disposition} onchange={() => { offset = 0; }}>
        <option value="">{tr('All')}</option>
        <option value="accept">{tr('Eligible')}</option>
        <option value="delay">{tr('Delayed')}</option>
        <option value="reject">{tr('Rejected')}</option>
      </select>
    </label>
    <label>
      {tr('Protocol')}
      <select aria-label={tr('Protocol')} bind:value={protocolFilter} onchange={() => { offset = 0; }}>
        <option value="">{tr('All')}</option>
        <option value="torrent">{tr('Torrent')}</option>
        <option value="usenet">{tr('Usenet')}</option>
      </select>
    </label>
    <label>
      {tr('Language filter')}
      <select aria-label={tr('Language filter')} bind:value={languageFilter} onchange={() => { offset = 0; }}>
        <option value="">{tr('All languages')}</option>
        {#each availableLanguages as lang (lang)}
          <option value={lang}>{lang}</option>
        {/each}
      </select>
    </label>
    <label>
      {tr('Indexer flag filter')}
      <select aria-label={tr('Indexer flag filter')} bind:value={flagFilter} onchange={() => { offset = 0; }}>
        <option value="">{tr('All flags')}</option>
        <option value="__any__">{tr('Any flag')}</option>
        {#each availableFlags as flag (flag)}
          <option value={flag}>{flag}</option>
        {/each}
      </select>
    </label>
    <label>
      {tr('History filter')}
      <select aria-label={tr('History filter')} bind:value={historyFilter} onchange={() => { offset = 0; }}>
        <option value="">{tr('All history')}</option>
        <option value="any">{tr('In history')}</option>
        {#if historyLoaded}
          <option value="none">{historyComplete ? tr('Never grabbed') : tr('Not in loaded history')}</option>
        {/if}
        <option value="grabbed">{tr('Grabbed')}</option>
        <option value="imported">{tr('Imported')}</option>
        <option value="failed">{tr('Failed')}</option>
        <option value="blocked">{tr('Blocked')}</option>
      </select>
    </label>
    <label>
      {tr('Sort releases by')}
      <select bind:value={column} onchange={() => { reverse = false; offset = 0; }}>
        {#each columns as name}
          <option value={name}>{tr(name)}</option>
        {/each}
      </select>
    </label>
    <button type="button" aria-pressed={reverse} onclick={() => { reverse = !reverse; offset = 0; }}>
      {tr('Reverse order')}
    </button>
  </div>

  <ReleaseCustomFilters bind:rules={customRules} bind:match={customMatch} onchange={() => { offset = 0; }} />

  {#if historyError}
    <p role="note" class="muted">{tr('Release history unavailable:')} {historyError}</p>
  {:else if historyLoaded && !historyComplete}
    <p role="note" class="muted">
      {tr('Showing latest')} {history.length} / {historyTotal} {tr('history events; releases without a badge may have older history.')}
    </p>
  {/if}

  <p role="status">{sorted.length} / {items.length} {tr('releases')}</p>
  {#if sorted.length}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div class="results" role="region" aria-label={tr('Release results')} use:scrollable onkeydown={popoverKeydown}>
      <table aria-label={tr('Ranked releases')}>
        <thead>
          <tr>
            {#each columns.slice(1) as name}
              <th scope="col" aria-sort={direction(name)}>
                <button type="button" onclick={() => sort(name)}>
                  {tr(name)}{column === name ? (direction(name) === 'ascending' ? ' ↑' : ' ↓') : ''}
                </button>
              </th>
            {/each}
          </tr>
        </thead>
        <tbody>
          {#each sorted.slice(start, start + 25) as item, index (itemKey(item, start + index))}
            {@const key = itemKey(item, start + index)}
            {@const release = item.metadata}
            {@const decision = item.decision}
            {@const proto = resolveReleaseProtocol(item)}
            {@const langs = releaseLanguages(item)}
            {@const flags = decodeIndexerFlags(decision.indexer_flags, domain)}
            {@const hist = matchReleaseHistory(release.title, history)}
            {@const cfIds = decision.custom_formats?.format_ids ?? []}
            {@const hasRejection = decision.disposition !== 'accept' || decision.reasons.length > 0 || !!decision.held_by || !!decision.not_before}
            {@const popoverId = `rejection-popover-${key.replace(/[^a-zA-Z0-9_-]/g, '-')}`}
            <tr>
              <td>
                <strong>{release.title ?? tr('Untitled release')}</strong>
                {@render children(item)}
              </td>
              <td>
                <span class={`badge proto-${proto}`}>{tr(protocolLabel(proto))}</span>
              </td>
              <td>
                {decision.parsed?.quality_name ?? (decision.quality_id == null ? tr('Quality unknown') : `Quality ${decision.quality_id}`)}
              </td>
              <td>
                {#if langs.length}
                  <ul class="chip-list">
                    {#each langs as lang (lang)}<li class="badge neutral">{lang}</li>{/each}
                  </ul>
                {:else}
                  <span>—</span>
                {/if}
              </td>
              <td>
                <span class="score-value">{decision.custom_formats?.score ?? '—'}</span>
                {#if cfIds.length}
                  <ul class="chip-list">
                    {#each cfIds as id (id)}
                      <li class="badge cf">{formats?.get(id) ?? `Format #${id}`}</li>
                    {/each}
                  </ul>
                {/if}
              </td>
              <td>
                {#if flags.length}
                  <ul class="chip-list">
                    {#each flags as flag (flag)}<li class="badge flag">{flag}</li>{/each}
                  </ul>
                {:else}
                  <span>—</span>
                {/if}
              </td>
              <td title={hist.time ? `${hist.label} · ${formatInstant(hist.time)}` : !historyLoaded ? tr('History unavailable') : historyComplete ? tr('No history recorded') : tr('Not in loaded history')}>
                {#if hist.status !== 'none'}
                  <span class={`badge hist-${hist.status}`}>{tr(hist.label)}</span>
                  {#if hist.time}<small class="muted">{age(hist.time)}</small>{/if}
                {:else}
                  <span>{historyLoaded ? '—' : '?'}</span>
                {/if}
              </td>
              <td title={formatInstant(release.published_at)}>{age(release.published_at)}</td>
              <td>{release.size_bytes == null ? '—' : formatBytes(release.size_bytes)}</td>
              <td>
                {release.seeders ?? '—'}
                {#if release.leechers != null}<br />{release.leechers} {tr('leechers')}{/if}
                {#if release.peers != null}<br />{release.peers} {tr('peers')}{/if}
              </td>
              <td>{item.indexer_name ?? item.indexer}</td>
              <td class="rejection-cell">
                {#if hasRejection}
                  {@const expanded = openRejectionKey === key}
                  <button
                    type="button"
                    class={`rejection-btn disp-${decision.disposition}`}
                    aria-expanded={expanded}
                    aria-controls={popoverId}
                    aria-label={tr('Rejection details for {0}', { 0: release.title ?? tr('Untitled release') })}
                    onclick={() => { openRejectionKey = expanded ? null : key; }}
                  >
                    <span aria-hidden="true">{decision.disposition === 'delay' ? '⏳' : '✕'}</span>
                    <span>
                      {decision.disposition === 'delay'
                        ? tr('Delayed')
                        : `${decision.reasons.length || 1} ${decision.reasons.length === 1 ? tr('rejection') : tr('rejections')}`}
                    </span>
                  </button>
                  {#if expanded}
                    <div
                      id={popoverId}
                      class="rejection-popover"
                      role="region"
                      aria-label={tr('Rejection reasons for {0}', { 0: release.title ?? tr('Untitled release') })}
                    >
                      <div class="popover-head">
                        <strong>{decision.disposition === 'delay' ? tr('Delayed') : tr('Rejected')}</strong>
                        <button type="button" onclick={() => { openRejectionKey = null; }}>{tr('Close details')}</button>
                      </div>
                      {#if decision.reasons.length}
                        <ul>
                          {#each decision.reasons as code, idx (`${code}:${idx}`)}
                            <li>{releaseReason(code)} <code>({code})</code></li>
                          {/each}
                        </ul>
                      {:else}
                        <p>{decision.disposition === 'delay' ? tr('Delayed.') : tr('Rejected.')}</p>
                      {/if}
                      {#if decision.held_by}
                        <p>{tr('Held by')} <a href={receiptHash(decision.held_by.receipt_id)}>{decision.held_by.title}</a>.</p>
                      {/if}
                      {#if decision.not_before}
                        <p>{tr('Eligible after')} {formatSeconds(decision.not_before)}</p>
                      {/if}
                      <p class="muted">
                        {tr('Indexer categories:')} {release.categories.join(', ') || tr('Not supplied')} ·
                        {tr('Quality ID:')} {decision.quality_id ?? tr('Unknown')}
                      </p>
                    </div>
                  {/if}
                {:else}
                  <span class="badge ok"><span aria-hidden="true">✓</span> {tr('Approved')}</span>
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else}
    <p>{tr('No releases match these filters.')}</p>
  {/if}
  {#if sorted.length > 25}
    <div class="pager">
      <button type="button" disabled={!start} onclick={() => { offset = start - 25; }}>{tr('Previous results')}</button>
      <span>{start + 1}–{Math.min(start + 25, sorted.length)} of {sorted.length}</span>
      <button type="button" disabled={start + 25 >= sorted.length} onclick={() => { offset = start + 25; }}>{tr('Next results')}</button>
    </div>
  {/if}
{/if}

<style>
  .filters { display: flex; flex-wrap: wrap; gap: .6rem; align-items: end; }
  label, input, select { max-width: 100%; min-width: 0; }
  .results { overflow: auto; max-width: 100%; }
  table { width: 100%; border-collapse: collapse; font-variant-numeric: tabular-nums; }
  th, td { padding: .5rem; text-align: start; vertical-align: top; border-bottom: 1px solid #cbd5de; }
  th button { white-space: nowrap; }
  td:first-child { min-width: min(20rem, 60vw); max-width: 32rem; overflow-wrap: anywhere; }
  .chip-list { list-style: none; padding: 0; margin: .25rem 0 0; display: flex; flex-wrap: wrap; gap: .25rem; }
  .score-value { font-weight: 700; display: inline-block; }
  .badge { display: inline-flex; align-items: center; gap: .25rem; padding: .12rem .42rem; border-radius: .3rem; font-size: .8rem; font-weight: 600; border: 1px solid #cbd5de; }
  .badge.proto-torrent { background: #e6f4ea; color: #135c2c; border-color: #a8dab5; }
  .badge.proto-usenet { background: #e8f0fb; color: #164480; border-color: #b1caf2; }
  .badge.proto-unknown, .badge.neutral { background: #f1f4f7; color: #243746; }
  .badge.cf { background: #edf3fc; color: #164480; border-color: #a9c5ed; }
  .badge.flag { background: #f4ecfb; color: #56217a; border-color: #d3b3eb; }
  .badge.ok, .badge.hist-imported, .badge.hist-grabbed { background: #e6f4ea; color: #135c2c; border-color: #a8dab5; }
  .badge.hist-failed, .badge.hist-blocked { background: #fdecee; color: #8c1d2c; border-color: #e5a3ac; }
  .badge.hist-ignored, .badge.hist-deleted { background: #fef4e2; color: #7a4b00; border-color: #e7c27d; }
  .rejection-cell { min-width: 9rem; }
  .rejection-btn { display: inline-flex; align-items: center; gap: .3rem; min-height: 2rem; font-size: .84rem; font-weight: 600; }
  .rejection-btn.disp-reject { background: #fdecee; color: #8c1d2c; border-color: #c95d6c; }
  .rejection-btn.disp-delay { background: #fef4e2; color: #7a4b00; border-color: #c79a44; }
  .rejection-popover { margin-top: .4rem; padding: .6rem; border: 1px solid #8c1d2c; border-radius: .35rem; background: var(--panel, #fff); color: var(--ink, #243746); min-width: 15rem; max-width: 24rem; box-shadow: 0 4px 12px #10233522; }
  .popover-head { display: flex; justify-content: space-between; align-items: center; gap: .5rem; margin-bottom: .35rem; }
  .rejection-popover ul { margin: .25rem 0 .4rem; padding-left: 1.15rem; font-size: .86rem; }
  .rejection-popover p { margin: .3rem 0; font-size: .85rem; }
  .pager { display: flex; flex-wrap: wrap; gap: .5rem; align-items: center; margin-top: .75rem; }
</style>
