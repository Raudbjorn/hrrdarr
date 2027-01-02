<script lang="ts">
  import { refreshOn } from './realtime';
  import { useTranslation } from './i18n';
  const tr = useTranslation();
  // Activity: every durable search command (Wanted bulk/search-all, library detail searches),
  // newest first, polled while Activity is visible. Read-only; cancellation and results stay
  // in the per-target search panel.
  import { formatSeconds } from './instant';
  import { onMount, untrack } from 'svelte';
  import type { ApiPage, CommandStatus, SearchCommand } from './api.generated';
  import { listAllSearchCommands } from './api';
  import { receiptHash } from './routes';
  import { SEARCH_ACTIVITY_IDLE_POLL_MS, SEARCH_ACTIVITY_PAGE_SIZE, SEARCH_STATUSES, STATUS_TEXT, nextPollMs, outcomeLabel, searchActivityQuery, statusSummary } from './search-activity';
  import { providerLabel, targetLabel } from './target-label';
  let { active = true }: { active?: boolean } = $props();

  let status = $state<'' | CommandStatus>(''), offset = $state(0);
  let page = $state<ApiPage<SearchCommand> | null>(null), loading = $state(false), error = $state('');
  let alive = true, refreshDue = false, timer: ReturnType<typeof setTimeout> | undefined;
  const date = (seconds: number | null) => seconds === null ? 'Not recorded' : formatSeconds(seconds);
  const summary = $derived(page ? statusSummary(page.total, page.items) : '');

  function schedule(ms: number) {
    clearTimeout(timer);
    if (alive && active && !document.hidden) timer = setTimeout(() => void read(), ms);
  }
  async function read() {
    if (!alive || !active || document.hidden) return;
    if (loading) { refreshDue = true; return; }
    clearTimeout(timer);
    loading = true;
    refreshDue = false;
    const query = searchActivityQuery(status, offset);
    const result = await listAllSearchCommands(query);
    if (!alive) return;
    loading = false;
    if (query === searchActivityQuery(status, offset)) {
      if (result.ok) { page = result.data; error = ''; } else error = result.error;
    }
    if (refreshDue) { void read(); return; }
    schedule(result.ok ? nextPollMs(result.data.items) : SEARCH_ACTIVITY_IDLE_POLL_MS);
  }
  function filter(next: '' | CommandStatus) { status = next; offset = 0; void read(); }
  function move(next: number) { offset = Math.max(0, next); void read(); }

  $effect(() => {
    const shown = active;
    untrack(() => { if (shown) void read(); else clearTimeout(timer); });
  });
  onMount(() => {
    alive = true;
    const visibility = () => { clearTimeout(timer); if (!document.hidden && active) void read(); };
    const unsubscribe = refreshOn(['command'], visibility);
    document.addEventListener('visibilitychange', visibility);
    return () => { unsubscribe(); alive = false; clearTimeout(timer); document.removeEventListener('visibilitychange', visibility); };
  });
</script>

<section class="surface" aria-labelledby="search-activity-heading" aria-busy={loading}>
  <h2 id="search-activity-heading">{tr("Search commands")}</h2>
  <p>{tr("Searches from Wanted and the library, newest first. A successful search does not confirm a download. Open a receipt to check submission and import progress.")}</p>
  <div class="controls">
    <label>{tr("Search status")}<select value={status} onchange={(event) => filter(event.currentTarget.value as '' | CommandStatus)}><option value="">{tr("All statuses")}</option>{#each SEARCH_STATUSES as value (value)}<option value={value}>{STATUS_TEXT[value]}</option>{/each}</select></label>
    <button type="button" disabled={loading} onclick={() => read()}>{tr("Refresh search commands")}</button>
  </div>
  {#if loading && !page}<p role="status">{tr("Loading search commands…")}</p>{/if}
  {#if error}<p class="error" role="alert">{tr("Search commands could not be loaded:")} {tr(error)}{page ? ' Showing the last successful read.' : ''}</p><button type="button" disabled={loading} onclick={() => read()}>{tr("Retry loading search commands")}</button>{/if}
  <p aria-live="polite">{summary}</p>
  {#if page}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (The wide table needs independent keyboard scrolling.) -->
    <div class="scroll" role="region" aria-label={tr("Search results and receipts")} tabindex="0"><table aria-label={tr("Search command history")}><thead><tr><th scope="col">{tr("Target")}</th><th scope="col">{tr("Status")}</th><th scope="col">{tr("Attempts / outcome")}</th><th scope="col">{tr("Releases fetched")}</th><th scope="col">{tr("Created")}</th><th scope="col">{tr("Command")}</th></tr></thead>
      <tbody>{#each page.items as command (command.id)}<tr data-status={command.status}>
        <th scope="row">{targetLabel(command.target, command.target_name)}<small>{command.source.media_type === 'tv' ? tr('TV') : tr('Movies')} · {command.mode} {tr("search on")} {providerLabel(command.indexer_name, 'indexer')}</small></th>
        <td>{STATUS_TEXT[command.status]}</td>
        <td>{command.attempts} / {outcomeLabel(command)}
          {#if command.selected_candidate_id}<br /><a href={receiptHash(command.selected_candidate_id)}>{tr("View receipt")}</a>{/if}
        </td>
        <td>{command.fetched}{command.fetch_complete ? '' : ' (incomplete)'}</td>
        <td>{date(command.created_at)}<small>{tr("Started")} {date(command.started_at)}{tr("; completed")} {date(command.completed_at)}</small></td>
        <td><small>{command.id}</small></td></tr>
      {:else}<tr><td colspan="6">{status ? `No ${STATUS_TEXT[status].toLowerCase()} search commands.` : tr('No search commands yet. Searches started from Wanted or library detail appear here.')}</td></tr>{/each}</tbody></table></div>
    {#if page.total > SEARCH_ACTIVITY_PAGE_SIZE}<div class="actions"><button type="button" disabled={loading || offset === 0} onclick={() => move(offset - SEARCH_ACTIVITY_PAGE_SIZE)}>{tr("Previous search commands")}</button><button type="button" disabled={loading || offset + SEARCH_ACTIVITY_PAGE_SIZE >= page.total} onclick={() => move(offset + SEARCH_ACTIVITY_PAGE_SIZE)}>{tr("Next search commands")}</button></div>{/if}
  {/if}
</section>

<style>
  a{color:var(--link, #194a8e);text-underline-offset:.15em}
  .surface{background:white;border:1px solid #cbd5de;padding:1.25rem;margin:1rem 0}.surface h2{margin-top:0}.controls{display:flex;flex-wrap:wrap;gap:1rem;margin-bottom:1rem;align-items:end}.controls label{min-width:180px}.scroll{overflow-x:auto}table{width:100%;border-collapse:collapse;text-align:left}th,td{padding:.7rem;border-bottom:1px solid #dce3e9;vertical-align:top}small{display:block;overflow-wrap:anywhere;color:var(--muted, #596b7b);font-weight:400}.actions{margin-top:1rem}@media(max-width:700px){.surface{padding:1rem}.controls{display:block}}
</style>
