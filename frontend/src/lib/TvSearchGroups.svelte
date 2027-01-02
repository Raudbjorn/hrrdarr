<script lang="ts">
  import { useTranslation } from './i18n';
  import { formatSeconds } from './instant';
  import { onMount } from 'svelte';
  import type { LibrarySeason, MediaDomain, TvSearchGroup } from './api.generated';
  import { cancelTvSearchGroup, listSeasonEpisodes, listTvSearchGroups, startTvSearchGroup } from './api';
  import ReleaseSearchPanel from './ReleaseSearchPanel.svelte';
  import {
    activeGroup, canRetry, pendingSearch, resolved, searchError, searchScope, validGroups,
    visibleGroups, type PendingSearch
  } from './tv-search-groups';

  const tr = useTranslation();

  let { seriesId, monitored, seasons, disabled, onsettings, onstate }: {
    seriesId: number; monitored: boolean; seasons: LibrarySeason[]; disabled: boolean;
    onsettings: (domain:MediaDomain)=>void;
    onstate?: (state: { ready: boolean; busy: boolean; hasPending: boolean; activeSeasons: number[]; activeSeries: boolean }) => void;
  } = $props();

  let interactive = $state<ReturnType<typeof listSeasonEpisodes> | null>(null);

  let groups = $state<TvSearchGroup[]>([]);
  let pending = $state<PendingSearch | null>(null);
  let selected = $state<number | null>(null);
  let busy = $state(false);
  let ready = $state(false);
  let error = $state('');
  let message = $state('');
  let storageWarning = $state(false);
  let alive = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const storageKey = $derived(`hrrdarr:tv-search:${seriesId}`);
  const visible = $derived(visibleGroups(groups));
  const eligible = $derived(selected === null || seasons.some(s => s.number === selected && s.monitored));
  const overlap = $derived(groups.some(g => activeGroup(g) &&
    (selected === null || g.season === null || g.season === selected)));

  $effect(() => {
    const active = groups.filter(activeGroup);
    onstate?.({
      ready,
      busy,
      hasPending: !!pending,
      activeSeasons: active.flatMap(g => (g.season === null ? [] : [g.season])),
      activeSeries: active.some(g => g.season === null),
    });
  });

  export function startSeasonSearch(seasonNumber: number) {
    const seasonEligible = seasons.some(s => s.number === seasonNumber && s.monitored);
    const seasonOverlap = groups.some(g => activeGroup(g) && (g.season === null || g.season === seasonNumber));
    if (!ready || busy || pending || !monitored || disabled || !seasonEligible || seasonOverlap) return;
    selected = seasonNumber;
    interactive = null;
    void submit({
      action: 'start',
      saved: Date.now(),
      input: { series_id: seriesId, request_id: crypto.randomUUID(), season: seasonNumber },
    });
  }

  function remember(next:PendingSearch | null) {
    pending = next;
    try {
      if (next) sessionStorage.setItem(storageKey,JSON.stringify(next));
      else sessionStorage.removeItem(storageKey);
    } catch {
      storageWarning = true;
    }
  }

  function schedule() {
    clearTimeout(timer);
    if (alive && !document.hidden && groups.some(activeGroup)) {
      timer = setTimeout(() => void read(),5000);
    }
  }

  async function read() {
    if (!alive || busy) return;
    clearTimeout(timer);
    busy = true;
    const result = await listTvSearchGroups(seriesId);
    if (!alive) return;
    busy = false;
    ready = false;
    if (!result.ok || !validGroups(result.data,seriesId)) {
      error = 'Could not check searches for this series. Refresh progress before starting another search.';
      return;
    }
    groups = result.data;
    ready = true;
    error = '';
    if (pending && resolved(pending, groups)) {
      message = pending.action === 'start' ? 'Search found in history.' : 'Search has ended. Check the recorded result.';
      remember(null);
    }
    schedule();
  }

  async function submit(action:PendingSearch) {
    if (!alive || busy || !ready || !canRetry(action,Date.now())) return;
    clearTimeout(timer);
    busy = true;
    error = '';
    message = '';
    remember(action);
    const result = action.action === 'start'
      ? await startTvSearchGroup(action.input) : await cancelTvSearchGroup(action.id);
    if (!alive) return;
    busy = false;
    if (!result.ok && result.status && [400,404,409,413,422,429].includes(result.status)) {
      remember(null);
      error = searchError(result.code);
      schedule();
      return;
    }
    // A lost response, malformed receipt or server error cannot authorize another POST.
    // Read the scoped history first. Only an explicit retry can repeat the original write.
    if (result.ok && validGroups([result.data],seriesId) && resolved(action,[result.data])) {
      remember(null);
      message = action.action === 'start' ? 'Search accepted.' : 'Search cancelled.';
      groups = [result.data, ...groups.filter(g => g.id !== result.data.id)];
    }
    await read();
  }

  function start() {
    if (pending || !monitored || disabled || !eligible || overlap) return;
    void submit({action:'start', saved:Date.now(), input:{
      series_id:seriesId, request_id:crypto.randomUUID(), ...(selected === null ? {} : {season:selected})
    }});
  }

  onMount(() => {
    alive = true;
    try { pending = pendingSearch(sessionStorage.getItem(storageKey),seriesId); }
    catch { storageWarning = true; }
    void read();
    const resume = () => { if (!document.hidden) void read(); };
    document.addEventListener('visibilitychange', resume);
    return () => {
      alive = false;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange',resume);
    };
  });
</script>

<section aria-label={tr("Series searches")}>
  <h3>{tr("Series searches")}</h3>
  <p class="muted">{tr("Search aired, monitored episodes for missing files and eligible upgrades. Matches can be sent to your download client.")}</p>
  {#if !monitored}
    <p>{tr("Monitor this series to start a search.")}</p>
  {:else if !seasons.some(s => s.monitored)}
    <p>{tr("With no monitored seasons, a series search checks only monitored missing episodes.")}</p>
  {/if}
  <div class="actions">
    <label>{tr("Search scope")}
      <select bind:value={selected} onchange={() => interactive=null} disabled={busy || !!pending || disabled}>
        <option value={null}>{tr("Whole series")}</option>
        {#each seasons as season (season.number)}
          <option value={season.number}>{searchScope(season.number)}{season.monitored ? '' : ' (unmonitored)'}</option>
        {/each}
      </select>
    </label>
    <button disabled={!ready || busy || !!pending || !monitored || !eligible || overlap || disabled} onclick={start}>
      {selected === null ? tr('Search series') : tr('Search season')}
    </button>
    {#if selected !== null}
      <button {disabled} aria-expanded={!!interactive}
        onclick={() => interactive=interactive ? null : listSeasonEpisodes(seriesId,selected!)}>
        {interactive ? 'Close interactive season search' : tr('Interactive season search')}
      </button>
    {/if}
    <button disabled={busy} onclick={() => void read()}>Check search progress</button>
  </div>
  {#if interactive && selected !== null}
    {#await interactive}
      <p role="status">{tr("Loading season episodes…")}</p>
    {:then page}
      {#if !page.ok}
        <p role="alert">{page.error}</p>
      {:else if !page.data.items.length}
        <p role="status">{tr("No episodes in this season.")}</p>
      {:else}
        <ReleaseSearchPanel target={{media_type:'episode',id:page.data.items[0].id}}
          season={selected} label={searchScope(selected)} initialSearch="interactive" {onsettings}/>
      {/if}
    {/await}
  {/if}
  {#if error}<p class="error" role="alert">{tr(error)}</p>{/if}
  {#if storageWarning}<p role="alert">{tr("This tab cannot save pending searches. Check progress after leaving the page.")}</p>{/if}
  {#if busy && !ready}<p role="status">{tr("Checking searches…")}</p>
  {:else if busy && pending}<p role="status">{tr("Submitting request…")}</p>
  {:else if message}<p role="status">{message}</p>{/if}
  {#if pending && !busy}
    <p role="alert">The {pending.action === 'start' ? 'search' : 'cancellation'} {tr("may have been accepted. Check progress before retrying.")}</p>
    <div class="actions">
      {#if canRetry(pending,Date.now())}
        <button disabled={!ready || disabled} onclick={() => pending && void submit(pending)}>{tr("Retry same request")}</button>
      {:else}
        <p>{tr("The retry window has closed. Check search history before starting again.")}</p>
      {/if}
      <button disabled={!ready} onclick={() => remember(null)}>Discard pending request</button>
    </div>
  {/if}
  {#if visible.length}
    <h4>{tr("Active and recent searches")}</h4>
    <ul>
      {#each visible as group (group.id)}
        <li>
          <strong>{searchScope(group.season)} · {group.status}</strong>
          <span>{formatSeconds(group.created_at)}</span>
          <span>{group.completed} {tr("completed,")} {group.failed} {tr("failed,")} {group.cancelled} {tr("cancelled of")} {group.total} {tr("episodes")}</span>
          {#if activeGroup(group)}
            <button disabled={!ready || busy || !!pending || disabled}
              onclick={() => void submit({action:'cancel',seriesId,id:group.id,saved:Date.now()})}>{tr("Cancel")} {searchScope(group.season).toLowerCase()} {tr("search")}</button>
          {/if}
        </li>
      {/each}
    </ul>
    {#if groups.some(activeGroup)}<p class="muted">{tr("Cancelling stops unfinished searches. Downloads already sent to a client may continue.")}</p>{/if}
  {:else if ready}
    <p>{tr("No recent searches for this series.")}</p>
  {/if}
</section>

<style>
  li { display:flex; flex-wrap:wrap; gap:.4rem .8rem; align-items:center; margin:.5rem 0 }
  ul { padding:0 }
  .actions { display:flex; flex-wrap:wrap; gap:.5rem; align-items:end }
</style>
