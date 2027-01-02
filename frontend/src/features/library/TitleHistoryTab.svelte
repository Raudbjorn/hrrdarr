<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import { onMount } from 'svelte';
  import { confirmation } from '../../lib/confirmation';
  import { formatInstant } from '../../lib/instant';
  import { failurePolicy, getHistory, markQueueFailed } from '../../lib/api';
  import type { HistoryQuery, MediaDomain } from '../../lib/api.generated';
  import {
    describeHistoryFailure,
    describeHistoryPage,
    formatCustomFormatScore,
    historyEventIcon,
    type HistoryErrorView,
    type HistoryEventView,
    type HistoryMarkFailed,
    type HistoryPageView,
  } from '../../lib/history-view';
  import ActivityIcon from '../activity/ActivityIcon.svelte';
  import HistoryDetailsModal from '../activity/HistoryDetailsModal.svelte';

  const tr = useTranslation();

  let { domain, id, title }: { domain: MediaDomain; id: number; title: string } = $props();
  const LIMIT = 25;
  let offset = $state(0);
  let page = $state<HistoryPageView | null>(null);
  let failure = $state<HistoryErrorView | null>(null);
  let loading = $state(false);
  let marking = $state(false), markNotice = $state(''), markError = $state('');
  let pendingFail = $state<{ ctx: HistoryMarkFailed; policyRevision: number | null; summary: string; opener: HTMLButtonElement | null } | null>(null);
  let activeDetail = $state<{ event: HistoryEventView; opener: HTMLButtonElement | null } | null>(null);
  let alive = true, epoch = 0;

  function queryFor(nextOffset: number): HistoryQuery {
    return domain === 'tv'
      ? { media_type: 'tv', series_id: id, limit: LIMIT, offset: nextOffset }
      : { media_type: 'movies', movie_id: id, limit: LIMIT, offset: nextOffset };
  }

  async function load(nextOffset = offset) {
    const version = ++epoch;
    offset = nextOffset;
    loading = true;
    failure = null;
    const result = await getHistory(queryFor(nextOffset));
    if (!alive || version !== epoch) return;
    loading = false;
    if (!result.ok) {
      failure = describeHistoryFailure(result);
      return;
    }
    const described = describeHistoryPage(result.data);
    if (described.kind === 'error') {
      page = null;
      failure = { code: 'invalid_response', status: null, title: 'Unrecognised response', advice: 'Reload to try again.', retryable: true, message: described.message };
      return;
    }
    page = described.view;
  }

  async function requestMarkFailed(event: HistoryEventView, opener: HTMLButtonElement | null) {
    const ctx = event.markFailed;
    if (!ctx || !ctx.command_id || marking || loading) return;
    marking = true;
    markError = '';
    markNotice = '';
    const policy = await failurePolicy(ctx.provider_id, ctx.media_type);
    if (!alive) return;
    marking = false;
    if (!policy.ok) {
      markError = `Could not check failure policy: ${policy.error}`;
      return;
    }
    if (policy.data.provider_revision !== ctx.provider_revision) {
      markError = 'The download client settings changed since this grab. Reload before marking failed.';
      return;
    }
    const summary = [
      policy.data.blocklist ? 'Block this title.' : 'Block only this release from its indexer.',
      policy.data.retry ? 'Request an automatic replacement search.' : 'Do not search automatically.',
    ].join(' ');
    pendingFail = { ctx, policyRevision: policy.data.revision, summary, opener };
  }

  async function confirmMarkFailed() {
    const pending = pendingFail;
    const commandId = pending?.ctx.command_id;
    if (!pending || !commandId || marking) return;
    marking = true;
    markError = '';
    markNotice = '';
    const { ctx, policyRevision } = pending;
    const result = await markQueueFailed({
      receipt_id: ctx.receipt_id,
      provider_id: ctx.provider_id,
      provider_revision: ctx.provider_revision,
      media_type: ctx.media_type,
      target: ctx.target,
      command_id: commandId,
      policy_revision: policyRevision,
      confirm: true,
    });
    if (!alive) return;
    marking = false;
    pendingFail = null;
    if (!result.ok) {
      markError = `Could not mark "${ctx.title}" as failed: ${result.error}`;
      return;
    }
    markNotice = `Marked "${ctx.title}" as failed. Client job and files remain in place.`;
    void load(offset);
  }

  onMount(() => {
    void load(0);
    return () => { alive = false; ++epoch; };
  });
</script>

<section class="title-history" aria-label={tr('History for {0}', { 0: title })} aria-busy={loading}>
  <div class="bar">
    <h2>History for {title}</h2>
    <button type="button" disabled={loading || marking} onclick={() => load(offset)}>{tr("Reload title history")}</button>
  </div>
  {#if loading}<p role="status">{tr("Loading title history…")}</p>{/if}
  {#if markNotice}<p role="status">{markNotice}</p>{/if}
  {#if markError}<p role="alert" class="error">{markError}</p>{/if}
  {#if failure}
    <div role="alert" class="error">
      <p>{failure.title}: {failure.message}</p>
      <button type="button" disabled={loading} onclick={() => load(offset)}>{tr("Retry")}</button>
    </div>
  {/if}
  {#if pendingFail}
    <div class="confirm" role="alertdialog" aria-labelledby="title-mark-failed-heading" tabindex="-1"
      {@attach confirmation(() => { if (!marking) pendingFail = null; }, pendingFail.opener ?? undefined)}>
      <h3 id="title-mark-failed-heading">{tr("Mark")} {pendingFail.ctx.title} {tr("as failed?")}</h3>
      <p>{tr("This prevents import from this receipt and cannot be undone.")} {pendingFail.summary}</p>
      <div class="actions">
        <button type="button" class="danger" disabled={marking} onclick={confirmMarkFailed}>{tr("Confirm mark as failed")}</button>
        <button type="button" disabled={marking} onclick={() => { pendingFail = null; }}>{tr("Cancel")}</button>
      </div>
    </div>
  {/if}
  {#if page}
    <p role="status">{page.rangeLabel}</p>
    {#if page.events.length}
      <div class="scroll">
        <table>
          <thead>
            <tr>
              <th scope="col">{tr("Event")}</th>
              <th scope="col">{tr("Target")}</th>
              <th scope="col">{tr("Custom format score")}</th>
              <th scope="col">Date</th>
              <th scope="col">{tr("Actions")}</th>
            </tr>
          </thead>
          <tbody>
            {#each page.events as event (event.key)}
              {@const icon = historyEventIcon(event)}
              <tr>
                <td>
                  <span class={`event-badge tone-${icon.tone}`}>
                    <ActivityIcon name={icon.kind} size={14} />
                    <strong>{event.eventLabel}</strong>
                  </span>
                  <small>{event.originLabel}</small>
                </td>
                <td>{event.target}</td>
                <td>
                  {#if event.customFormatScore !== null}
                    <span>{formatCustomFormatScore(event.customFormatScore)}</span>
                  {:else}
                    <em>{formatCustomFormatScore(null)}</em>
                  {/if}
                  {#if event.customFormats.length}<small>{event.customFormats.join(', ')}</small>{/if}
                </td>
                <td><time datetime={event.time}>{formatInstant(event.time)}</time></td>
                <td>
                  <div class="row-actions">
                    <button
                      type="button"
                      class="details-btn"
                      aria-haspopup="dialog"
                      aria-label={tr('Details for {0}: {1}', { 0: event.eventLabel, 1: event.target })}
                      onclick={e => { activeDetail = { event, opener: e.currentTarget }; }}
                    >
                      <ActivityIcon name="info" size={14} />
                      <span>{tr('Details')}</span>
                    </button>
                    {#if event.markFailed && event.markFailed.command_id}
                      <button type="button" class="danger" disabled={loading || marking || !!pendingFail} onclick={e => requestMarkFailed(event, e.currentTarget)}>{tr("Mark as failed")}</button>
                    {/if}
                  </div>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      {#if page.prevOffset !== null || page.nextOffset !== null}
        <nav class="actions" aria-label={tr("Title history pages")}>
          <button type="button" disabled={loading || page.prevOffset === null} onclick={() => { if (page?.prevOffset != null) void load(page.prevOffset); }}>Previous history page</button>
          <button type="button" disabled={loading || page.nextOffset === null} onclick={() => { if (page?.nextOffset != null) void load(page.nextOffset); }}>{tr("Next history page")}</button>
        </nav>
      {/if}
    {:else}
      <p>{tr("No history events recorded for")} {title}.</p>
    {/if}
  {/if}
  {#if activeDetail}
    <HistoryDetailsModal
      event={activeDetail.event}
      busy={loading || marking || !!pendingFail}
      onmarkfailed={ev => {
        const opener = activeDetail?.opener ?? null;
        void requestMarkFailed(ev, opener);
      }}
      onclose={() => {
        const opener = activeDetail?.opener;
        activeDetail = null;
        opener?.focus();
      }}
    />
  {/if}
</section>

<style>
  .title-history { margin-block: 1rem; overflow-wrap: anywhere; }
  .bar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: .6rem; }
  .scroll { overflow-x: auto; }
  table { width: 100%; border-collapse: collapse; text-align: left; }
  th, td { padding: .55rem; border-bottom: 1px solid #cbd5de; vertical-align: top; }
  th { white-space: nowrap; }
  small { display: block; color: var(--muted, #4b6173); }
  .confirm { border: 2px solid #a12637; padding: 1rem; margin: .75rem 0; background: #fff7f8; }
  .danger { color: var(--danger, #a12637); }
  .row-actions { display: flex; flex-wrap: wrap; gap: .4rem; align-items: center; }
  .details-btn { display: inline-flex; align-items: center; gap: .3rem; }
  .event-badge {
    display: inline-flex;
    align-items: center;
    gap: .3rem;
    padding: .1rem .45rem;
    border-radius: 999px;
    border: 1px solid transparent;
    font-size: .85rem;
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
</style>
