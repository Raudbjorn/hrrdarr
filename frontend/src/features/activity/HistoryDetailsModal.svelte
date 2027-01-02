<script lang="ts">
  import { onMount } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import { formatInstant } from '../../lib/instant';
  import { receiptHash } from '../../lib/routes';
  import {
    formatCustomFormatScore,
    historyEventIcon,
    type HistoryEventView,
  } from '../../lib/history-view';
  import ActivityIcon from './ActivityIcon.svelte';

  const tr = useTranslation();

  let {
    event,
    busy = false,
    onmarkfailed,
    onclose,
  }: {
    event: HistoryEventView;
    busy?: boolean;
    onmarkfailed?: (event: HistoryEventView) => void;
    onclose: () => void;
  } = $props();

  let dialog: HTMLDialogElement;
  const icon = $derived(historyEventIcon(event));

  onMount(() => {
    dialog.showModal();
  });
</script>

<dialog bind:this={dialog} class="history-details-dialog" aria-labelledby="history-details-title" {onclose}>
  <header class="modal-header">
    <div class="title-block">
      <div class="badges">
        <span class={`badge tone-${icon.tone}`}>
          <ActivityIcon name={icon.kind} size={14} />
          <span>{tr(icon.label)}</span>
        </span>
        <span class="badge tone-neutral">{event.domain}</span>
      </div>
      <h2 id="history-details-title">{event.eventLabel}: {event.target}</h2>
      <p class="subtitle">
        {event.originLabel} · {event.timeLabel}: <time datetime={event.time}>{formatInstant(event.time)}</time>
      </p>
    </div>
    <button type="button" onclick={() => dialog.close()}>{tr('Close')}</button>
  </header>

  {#each event.warnings as warning (warning)}
    <p class="error" role="alert">{tr(warning)}</p>
  {/each}

  <section class="detail-section" aria-labelledby="history-release-heading">
    <h3 id="history-release-heading">{tr('Release details')}</h3>
    <dl class="detail-grid" aria-label={tr('Release details')}>
      {#each event.columns as item (item.label)}
        <div>
          <dt>{tr(item.label)}</dt>
          <dd>{#if item.recorded}{item.value}{:else}<em>{item.value}</em>{/if}</dd>
        </div>
      {/each}
    </dl>
    <p class="score-line">
      <strong>{tr('Custom format score:')}</strong>
      {#if event.customFormatScore !== null}
        <code>{formatCustomFormatScore(event.customFormatScore)}</code>
        {#if event.customFormats.length}
          ({event.customFormats.join(', ')})
        {/if}
      {:else}
        <em>{formatCustomFormatScore(null)}</em>
      {/if}
    </p>
  </section>

  <section class="detail-section" aria-labelledby="history-metadata-heading">
    <h3 id="history-metadata-heading">{tr('Event and download metadata')}</h3>
    {#if event.sourceEventType !== null}
      <p class="source-note">
        {tr('Original source event type:')} <code>{event.sourceEventType}</code>
        {#if event.sourceCodeNote} — {event.sourceCodeNote}{/if}
      </p>
    {/if}
    <dl class="facts-list">
      {#each event.facts as item (item.label)}
        <dt>{tr(item.label)}</dt>
        <dd>
          {#if item.label === 'Receipt' && item.recorded && event.receiptId}
            <a href={receiptHash(event.receiptId)} onclick={() => dialog.close()}><code>{item.value}</code></a>
          {:else if item.recorded}
            <code>{item.value}</code>
          {:else}
            <em>{item.value}</em>
          {/if}
        </dd>
      {/each}
    </dl>
  </section>

  {#if event.markFailed && event.markFailed.command_id && onmarkfailed}
    <footer class="modal-footer">
      <button
        type="button"
        class="danger"
        disabled={busy}
        onclick={() => { dialog.close(); onmarkfailed(event); }}
      >
        {tr('Mark as failed')}
      </button>
    </footer>
  {/if}
</dialog>

<style>
  .history-details-dialog {
    width: min(46rem, 95vw);
    max-height: 90vh;
    border: 1px solid var(--line, #cbd5de);
    border-radius: .5rem;
    padding: 1.25rem;
    color: var(--ink, #15212b);
    background: var(--panel, #fff);
    overflow: auto;
  }
  .history-details-dialog::backdrop { background: #10233588; }
  .modal-header {
    display: flex;
    justify-content: space-between;
    align-items: start;
    gap: 1rem;
    border-bottom: 1px solid var(--line, #dce3e9);
    padding-bottom: .75rem;
    margin-bottom: 1rem;
  }
  .title-block { display: grid; gap: .35rem; min-width: 0; }
  .title-block h2 { margin: 0; font-size: 1.2rem; overflow-wrap: anywhere; }
  .subtitle { margin: 0; color: var(--muted, #475569); font-size: .9rem; }
  .badges { display: flex; flex-wrap: wrap; gap: .4rem; }
  .badge {
    display: inline-flex;
    align-items: center;
    gap: .3rem;
    padding: .15rem .5rem;
    border-radius: 999px;
    border: 1px solid transparent;
    font-size: .8rem;
    font-weight: 600;
  }
  .tone-info { background: #e6f0fc; color: #13437f; border-color: #8cb5e8; }
  .tone-success { background: #e4f5ea; color: #11552c; border-color: #7fc79a; }
  .tone-warning { background: #fef3dc; color: #6e4100; border-color: #d9a441; }
  .tone-danger { background: #fdebec; color: #8f1c2b; border-color: #d98791; }
  .tone-neutral { background: #eef2f6; color: #33485a; border-color: #b4c3d0; }
  :global(html[data-theme="dark"]) .tone-info { background: #1c3554; color: #c4e0ff; border-color: #5d97d6; }
  :global(html[data-theme="dark"]) .tone-success { background: #153924; color: #b8f2ca; border-color: #58b67b; }
  :global(html[data-theme="dark"]) .tone-warning { background: #443012; color: #fde3a7; border-color: #d8a346; }
  :global(html[data-theme="dark"]) .tone-danger { background: #4b1d22; color: #ffc8c4; border-color: #e07b82; }
  :global(html[data-theme="dark"]) .tone-neutral { background: #243444; color: #d7e3ee; border-color: #6b8196; }
  .detail-section { margin: 1rem 0; }
  .detail-section h3 { margin: 0 0 .5rem; font-size: 1rem; }
  .detail-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(10rem, 1fr));
    gap: .65rem;
    margin: 0;
  }
  .detail-grid div {
    padding: .5rem .65rem;
    border: 1px solid var(--line, #dce3e9);
    border-radius: .35rem;
  }
  .detail-grid dt { font-size: .82rem; color: var(--muted, #475569); }
  .detail-grid dd { margin: .2rem 0 0; font-weight: 600; overflow-wrap: anywhere; }
  .score-line, .source-note { margin: .7rem 0 0; }
  .facts-list {
    display: grid;
    grid-template-columns: minmax(9rem, 13rem) minmax(0, 1fr);
    gap: .4rem .8rem;
    margin: .5rem 0 0;
  }
  .facts-list dt { font-weight: 600; color: var(--muted, #475569); }
  .facts-list dd { margin: 0; overflow-wrap: anywhere; }
  code { font-size: .88em; overflow-wrap: anywhere; }
  .danger { color: var(--danger, #a12637); }
  .modal-footer {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: .6rem;
    padding-top: .75rem;
    border-top: 1px solid var(--line, #dce3e9);
  }
  @media (max-width: 600px) {
    .facts-list { grid-template-columns: 1fr; }
  }
</style>
