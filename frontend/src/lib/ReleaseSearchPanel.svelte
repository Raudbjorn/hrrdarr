<script lang="ts">
  import { useTranslation } from './i18n';
  import { formatSeconds } from './instant';
  import { onMount } from 'svelte';
  import SearchGrabPanel from './SearchGrabPanel.svelte';
  import type {
    EvaluatedRelease,
    MediaDomain,
    MediaTarget,
    NamedHistoryEvent,
    ReleaseTarget,
    SearchMode,
  } from './api.generated';
  import { getHistory, listCustomFormats } from './api';
  import { releaseReason } from './release-reasons';
  import { receiptHash } from './routes';

  const tr = useTranslation();
  let {
    target,
    label,
    onsettings,
    season,
    initialSearch = 'interactive',
  }: {
    initialSearch?: SearchMode | false;
    target: MediaTarget;
    label: string;
    onsettings: (domain: MediaDomain) => void;
    season?: number;
  } = $props();

  const domain = $derived<MediaDomain>(target.media_type === 'episode' ? 'tv' : 'movies');
  let formats = $state(new Map<number, string>());
  let formatError = $state('');
  let history = $state<NamedHistoryEvent[]>([]);
  let historyLoaded = $state(false);
  let historyComplete = $state(false);
  let historyTotal = $state(0);
  let historyError = $state('');
  let historyEpoch = 0;
  let alive = true;

  async function loadHistory() {
    const epoch = ++historyEpoch;
    const collected: NamedHistoryEvent[] = [];
    let total = 0;
    const baseQuery =
      target.media_type === 'episode'
        ? { media_type: 'tv' as const, episode_id: target.id, limit: 100 }
        : { media_type: 'movies' as const, movie_id: target.id, limit: 100 };
    for (let page = 0; page < 5; page++) {
      const response = await getHistory({ ...baseQuery, offset: page * 100 });
      if (!alive || epoch !== historyEpoch) return;
      if (!response.ok) {
        historyError = response.error;
        if (page === 0) {
          historyLoaded = false;
          historyComplete = false;
        } else {
          history = collected;
          historyLoaded = true;
          historyComplete = false;
        }
        return;
      }
      collected.push(...response.data.items);
      total = response.data.total;
      if (!response.data.items.length || collected.length >= total) break;
    }
    history = collected;
    historyTotal = total;
    historyLoaded = true;
    historyComplete = collected.length >= total;
    historyError = '';
  }

  function matched(found: ReleaseTarget | null) {
    if (!found) return 'no library target';
    if (found.media_type === 'movies') {
      return target.media_type === 'movie' && target.id === found.movie_id
        ? label
        : `a different movie (ID ${found.movie_id})`;
    }
    if (target.media_type !== 'episode' || !found.episode_ids.includes(target.id)) {
      return `different episodes (IDs ${found.episode_ids.join(', ')})`;
    }
    return found.episode_ids.length === 1
      ? label
      : `${label}, in a pack of ${found.episode_ids.length} episodes`;
  }

  onMount(() => {
    alive = true;
    void listCustomFormats(domain).then(response => {
      if (!alive) return;
      if (response.ok) formats = new Map(response.data.map(f => [f.id, f.name]));
      else formatError = response.error;
    });
    void loadHistory();
    return () => {
      alive = false;
      ++historyEpoch;
    };
  });
</script>

{#snippet releaseSummary(item: EvaluatedRelease)}
  {@const decision = item.decision}
  {#if decision.reasons.length}
    <p class="decision-line">
      {decision.disposition === 'reject' ? tr('Rejected') : decision.disposition === 'delay' ? tr('Delayed') : tr('Eligible')}:
      {decision.reasons.map(releaseReason).join('; ')}.
    </p>
  {:else}
    <p class="decision-line">
      {decision.disposition === 'accept'
        ? tr('Eligible for this target.')
        : decision.disposition === 'reject'
          ? tr('Rejected.')
          : tr('Delayed.')}
    </p>
  {/if}
  {#if decision.target}
    <p class="match-line">{tr('Matched')} {matched(decision.target)}</p>
  {/if}
  {#if decision.held_by}
    <p class="decision-line">{tr('Held by')} <a href={receiptHash(decision.held_by.receipt_id)}>{decision.held_by.title}</a>.</p>
  {/if}
  {#if decision.not_before}
    <p class="decision-line">{tr('Eligible after')} {formatSeconds(decision.not_before)}</p>
  {/if}
{/snippet}

<section aria-label={tr('Release search')} class="release-search">
  <div class="search-header">
    <div>
      <h2>{tr('Release search')}</h2>
      <p>
        {#if season !== undefined}
          Direct season-pack searches for {label} query all enabled indexers and bypass background availability and delay rules. No download starts until you choose one.
        {:else}
          Direct searches for {label} query all enabled indexers and bypass background availability and delay rules. Interactive results never download until you choose one.
        {/if}
      </p>
    </div>
    <button type="button" onclick={() => onsettings(domain)}>{tr('Open background delay settings')}</button>
  </div>
  {#if formatError}<p role="alert">{tr('Format names unavailable.')} {formatError}</p>{/if}
  <SearchGrabPanel
    {initialSearch}
    {target}
    {season}
    {formats}
    {history}
    {historyLoaded}
    {historyComplete}
    {historyTotal}
    {historyError}
    onrefreshhistory={() => void loadHistory()}
    {releaseSummary}
  />
</section>

<style>
  .release-search { border-top: 2px solid #245ba8; margin-top: 1.5rem; padding-top: 1rem; overflow-wrap: anywhere; }
  .search-header { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: start; gap: .75rem; margin-bottom: .75rem; }
  .search-header h2 { margin: 0 0 .25rem; }
  .search-header p { margin: 0; }
  .decision-line, .match-line { margin: .25rem 0; font-size: .88rem; }
  .match-line { color: var(--muted, #435c72); }
</style>
