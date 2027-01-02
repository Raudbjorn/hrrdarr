<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { formatSeconds } from './instant';
  import { onMount } from 'svelte';
  import { onReconnect } from './connection';
  import type { ApiPage, MediaDomain, RssCandidate } from './api.generated';
  import QueueFacts from './QueueFacts.svelte';
  import { grabPending, pendingQueue, removePending } from './api';

  const tr = useTranslation();

  let { domain, term }: { domain: MediaDomain; term: string } = $props();
  const label = $derived(domain === 'tv' ? 'TV' : 'Movie');
  let page = $state<ApiPage<RssCandidate> | null>(null);
  let selected = $state<string[]>([]);
  let busy = $state(false), error = $state(''), notice = $state('');
  const visible = $derived(page?.items.filter(c => c.title.toLocaleLowerCase().includes(term)) ?? []);
  const chosen = $derived(visible.filter(c => eligible(c) && selected.includes(c.id)));

  function eligible(c: RssCandidate) {
    return c.origin.kind === 'rss' && c.status === 'pending' && !c.queue_grab_requested
      && c.target?.media_type === domain && (c.target.media_type === 'movies' || c.target.episode_ids.length > 0)
      && c.source.media_type === domain && !c.attempts && !c.client_attempts.length && !c.error_code
      && (!c.reasons.length || (c.reasons.length === 1 && c.reasons[0] === 'configured_delay'));
  }

  async function refresh(offset = 0) {
    if (busy) return;
    busy = true;
    selected = [];
    error = '';
    const result = await pendingQueue(domain, offset);
    page = result.ok ? result.data : null;
    if (!result.ok) error = result.error;
    busy = false;
  }

  async function act(rows: RssCandidate[], action: 'grab' | 'remove' | 'block') {
    if (busy || !rows.length || !rows.every(eligible)) return;
    const names = rows.map(row => row.title).join('\n');
    const question = action === 'grab' ? `Request ${label} downloads now? This skips the configured delay. Other RSS rules still apply.`
      : action === 'block' ? 'Remove and block these releases from the same indexer?' : 'Remove these pending releases without downloading them?';
    if (!await confirmAction(`${question}\n\n${names}`)) return;
    busy = true;
    notice = error = '';
    const ids = rows.map(row => row.id);
    const result = action === 'grab' ? await grabPending(domain, ids) : await removePending(domain, ids, action === 'block');
    busy = false;
    if (result.ok) {
      notice = action === 'grab' ? `Requested ${result.data}. Check RSS receipts for submission outcomes.`
        : `Removed ${result.data} pending releases${action === 'block' ? ' and added them to the blocklist' : ''}.`;
      await refresh(page?.offset);
    } else {
      selected = [];
      page = null;
      error = result.error + (!result.status || result.status >= 500
        ? ' The request may have committed. Check RSS receipts before trying again.'
        : ' Refresh pending releases before trying again.');
    }
  }
  onMount(() => { void refresh(); return onReconnect(() => { if (!error) void refresh(page?.offset); }); });
</script>

<section aria-label={tr('{0} pending releases', { 0: label })}>
  <header>
    <h3>{label} {tr("pending releases")}</h3>
    <button disabled={busy} onclick={() => refresh()}>{tr("Refresh pending releases")}</button>
  </header>
  {#if busy}<p role="status">{tr("Checking releases…")}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if page}
    {#if visible.length}
      <ul>
        {#each visible as row (row.id)}
          <li>
            {#if eligible(row)}
              <label><input type="checkbox" disabled={busy} value={row.id} bind:group={selected} />{row.title}</label>
              <button disabled={busy} onclick={() => act([row], 'grab')}>{tr("Grab now")}</button>
              <button disabled={busy} onclick={() => act([row], 'remove')}>{tr("Remove")}</button>
              <button disabled={busy} onclick={() => act([row], 'block')}>{tr("Remove and blocklist")}</button>
            {:else}
              <strong>{row.title}</strong>
              {row.queue_grab_requested ? tr('Grab requested') : tr('Awaiting worker review')}
            {/if}
            <QueueFacts {domain} title={row.title} />
            <small>{row.error_code ?? row.reasons.join(', ')}
              {#if row.not_before}{tr("Next check")} {formatSeconds(row.not_before)}{/if}
            </small>
          </li>
        {/each}
      </ul>
      {#if visible.some(eligible)}
        <button disabled={busy || !chosen.length} onclick={() => act(chosen, 'grab')}>{tr("Grab selected (")}{chosen.length})</button>
        <button disabled={busy || !chosen.length} onclick={() => act(chosen, 'remove')}>{tr("Remove selected")}</button>
        <button disabled={busy || !chosen.length} onclick={() => act(chosen, 'block')}>{tr("Remove and blocklist selected")}</button>
      {/if}
    {:else}<p>{page.total ? tr('No matching pending releases on this page.') : tr('No pending releases.')}</p>{/if}
    {#if page.offset || page.total > page.limit}
      <button disabled={busy || !page.offset} onclick={() => refresh(Math.max(0, page!.offset - page!.limit))}>{tr("Previous releases")}</button>
      <button disabled={busy || page.offset + page.limit >= page.total} onclick={() => refresh(page!.offset + page!.limit)}>{tr("Next releases")}</button>
    {/if}
  {/if}
</section>

<style>
  section { border-top: 1px solid #cbd5de; margin-top: 1rem; padding-top: 1rem; }
  header, li, label { display: flex; align-items: center; gap: .6rem; flex-wrap: wrap; }
  header { justify-content: space-between; }
  h3, ul { margin: 0; padding: 0; }
  li { margin: .75rem 0; }
  input { width: auto; }
  small { color:var(--muted, #485f72); }
  [role=alert] { color:var(--danger, #86232e); }
</style>
