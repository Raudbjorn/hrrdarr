<script module lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { formatSeconds } from './instant';
  import type { SearchCommandInput } from './api.generated';
  // A keyed panel can unmount while a write is in flight. Keep only its readback identity
  // and, for creation, the original idempotent request. Never persist provider credentials.
  const unresolved = new Map<string, { id: string; input: SearchCommandInput | null; writing: boolean }>();
</script>

<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount, type Snippet } from 'svelte';
  import RankedReleases from './RankedReleases.svelte';
  import GrabOverrideForm from './GrabOverrideForm.svelte';
  import {
    clientAttemptLabel,
    eligibleDownloadClient,
    indexerScope,
    isIndexer,
    mergeProviderPages,
    protocolOf,
  } from './provider-draft';
  import type {
    ApiPage,
    EvaluatedRelease,
    MediaDomain,
    MediaTarget,
    NamedHistoryEvent,
    Provider,
    SearchCommand,
    SearchMode,
    SearchResult,
  } from './api.generated';
  import {
    getProvider,
    listProviders,
    listSearchCommands,
    getSearchCommand,
    deleteSearchCommand,
    createSearchCommand,
    cancelSearchCommand,
    listSearchResults,
    grabSearchResult,
    type SearchGrabInput,
  } from './api';
  import { hashFor, libraryHash, receiptHash } from './routes';
  import { isActiveSearch as active } from './search-activity';
  import { providerLabel } from './target-label';
  import { eventReason } from './release-reasons';
  import { unresolvedWrites } from './unresolved-writes';

  const tr = useTranslation();

  let {
    target,
    season,
    initialSearch = 'interactive',
    formats = new Map<number, string>(),
    history = [],
    historyLoaded = true,
    historyComplete = true,
    historyTotal = 0,
    historyError = '',
    onrefreshhistory,
    releaseSummary,
  }: {
    initialSearch?: SearchMode | false;
    target: MediaTarget;
    season?: number;
    formats?: ReadonlyMap<number, string>;
    history?: readonly NamedHistoryEvent[];
    historyLoaded?: boolean;
    historyComplete?: boolean;
    historyTotal?: number;
    historyError?: string;
    onrefreshhistory?: () => void;
    releaseSummary: Snippet<[EvaluatedRelease]>;
  } = $props();

  const key = $derived(`${target.media_type}:${target.id}:${season ?? ''}`);
  const bannerKey = $derived(`search:${key}`);
  const domain = $derived<MediaDomain>(target.media_type === 'episode' ? 'tv' : 'movies');
  const currentRouteHash = () =>
    typeof location !== 'undefined' && location.hash.startsWith('#/') ? location.hash : libraryHash(domain);

  let providers = $state<ApiPage<Provider> | null>(null);
  let knownProviders = $state<Provider[]>([]);
  let indexer = $state<Provider | null>(null);
  let client = $state<Provider | null>(null);
  let indexerId = $state('all');
  let clientId = $state('');
  let providerBusy = $state(false);
  let providerError = $state('');

  type EnrichedOffer = SearchResult & { indexer: string; command: SearchCommand };
  let commands = $state<ApiPage<SearchCommand> | null>(null);
  let selected = $state<SearchCommand | null>(null);
  let results = $state<EnrichedOffer[] | null>(null);
  let resultsCommandId = $state<string | null>(null);
  let resultsFetchedCount = $state(-1);
  let resultsTotal = $state(0);
  let resultsTruncated = $state(false);
  let lastObservedReceiptSig = '';
  let overrideResultId = $state<string | null>(null);
  let commandOffset = $state(0);
  let reading = $state(false);
  let saving = $state(false);
  let uncertain = $state(false);
  let pending: SearchCommandInput | null = $state(null);
  let retryMissing = $state(false);
  let error = $state('');
  let notice = $state('');
  let alive = true;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const all = $derived(indexerId === 'all');
  const boundClientId = $derived(indexerScope(indexer, domain)?.download_client_id);
  const boundClientName = $derived.by(
    () => knownProviders.find(p => p.id === boundClientId)?.name ?? boundClientId,
  );
  const when = (seconds: number) => formatSeconds(seconds);
  const eligible = (p: Provider) => {
    const scope = indexerScope(p, domain);
    return (
      p.enabled &&
      isIndexer(p) &&
      scope !== null &&
      (scope.enable_interactive_search !== false || scope.enable_automatic_search !== false)
    );
  };
  const indexers = $derived.by(() => providers?.items.filter(eligible) ?? []);
  const anyInteractiveKnown = $derived(
    knownProviders.some(p => eligible(p) && indexerScope(p, domain)?.enable_interactive_search !== false) ||
      (providers !== null && providers.total > knownProviders.length),
  );
  const anyAutomaticKnown = $derived(
    knownProviders.some(p => eligible(p) && indexerScope(p, domain)?.enable_automatic_search !== false) ||
      (providers !== null && providers.total > knownProviders.length),
  );
  const selectionReady = $derived.by(
    () =>
      !!indexer?.enabled &&
      !!indexerScope(indexer, domain) &&
      (!clientId || eligibleDownloadClient(client, domain, indexer)),
  );
  const interactiveReady = $derived(
    all
      ? anyInteractiveKnown
      : selectionReady && indexerScope(indexer, domain)?.enable_interactive_search !== false,
  );
  const automaticReady = $derived(
    all
      ? anyAutomaticKnown
      : selectionReady && indexerScope(indexer, domain)?.enable_automatic_search !== false,
  );
  const latestGrab = $derived.by(() =>
    selected?.selected_candidate_id
      ? null
      : commands?.items.find(c => (c.season ?? undefined) === season && c.selected_candidate_id !== null) ?? null,
  );

  function resolveOfferProtocol(offer: SearchResult, command: SearchCommand): string | undefined {
    if (offer.protocol) return offer.protocol;
    const providerId = offer.indexer_id ?? command.source?.indexer_id;
    const found = knownProviders.find(p => p.id === providerId);
    if (found) return protocolOf(found.settings.implementation);
    return undefined;
  }

  async function readOffers(command: SearchCommand, refresh: boolean) {
    if (
      command.target.media_type !== target.media_type ||
      command.target.id !== target.id ||
      (command.season ?? undefined) !== season
    ) {
      error = 'Search target changed.';
      return false;
    }
    if (!command.fetch_complete) {
      results = [];
      resultsCommandId = command.id;
      resultsFetchedCount = command.fetched;
      resultsTotal = 0;
      resultsTruncated = false;
      return true;
    }
    const cached = results?.filter(item => item.command_id === command.id);
    if (
      !refresh &&
      cached &&
      resultsCommandId === command.id &&
      resultsFetchedCount === command.fetched &&
      cached.every(item => item.expires_at * 1000 > Date.now())
    ) {
      results = cached.map(item => ({ ...item, command }));
      return true;
    }
    const items: EnrichedOffer[] = [];
    const fallbackIndexer = providerLabel(command.indexer_name, 'indexer');
    let total = 0;
    let truncated = false;
    const MAX_SERVER_OFFSET = 10_000;
    for (let offset = 0; offset <= MAX_SERVER_OFFSET; ) {
      const offers = await listSearchResults(command.id, offset, 100);
      if (!alive) return false;
      if (!offers.ok) {
        error = offers.error;
        return false;
      }
      total = offers.data.total;
      items.push(
        ...offers.data.items.map(item => ({
          ...item,
          indexer: item.indexer_name || fallbackIndexer,
          protocol: resolveOfferProtocol(item, command),
          command,
        })),
      );
      if (!offers.data.items.length || !offers.data.limit) break;
      offset += offers.data.items.length;
      if (offset >= total) break;
      if (offset > MAX_SERVER_OFFSET) {
        truncated = true;
        break;
      }
    }
    results = items;
    resultsCommandId = command.id;
    resultsFetchedCount = command.fetched;
    resultsTotal = total;
    resultsTruncated = truncated || (total > items.length && items.length > 0);
    return true;
  }

  function poll() {
    clearTimeout(timer);
    if (alive && !document.hidden && !uncertain && !pending) {
      timer = setTimeout(() => void read(), 5000);
    }
  }

  async function loadProviders(offset = 0, reload = false) {
    if (providerBusy || saving) return;
    providerBusy = true;
    providerError = '';
    const response = await listProviders(offset, target);
    if (!alive) return;
    if (response.ok) {
      providers = response.data;
      knownProviders = reload ? response.data.items : mergeProviderPages(knownProviders, response.data.items);
      for (const choice of [indexer, client]) {
        if (!choice) continue;
        let current = providers.items.find(p => p.id === choice.id);
        if (!current && reload && choice === client) {
          const detail = await getProvider(choice.id);
          if (!alive) return;
          if (detail.ok) current = detail.data;
          else providerError = detail.error;
        }
        if (
          (current || reload) &&
          (!current || current.revision !== choice.revision || !current.enabled || !current.settings[domain])
        ) {
          indexer = null;
          client = null;
          indexerId = 'all';
          clientId = '';
          providerError ||= 'The selected provider changed. Review the indexer and download client before searching.';
          break;
        }
      }
    } else {
      providerError = response.error;
    }
    providerBusy = false;
  }

  function chooseIndexer() {
    if (all) {
      client = null;
      clientId = '';
      indexer = null;
      return;
    }
    indexer = knownProviders.find(p => p.id === indexerId) ?? providers?.items.find(p => p.id === indexerId) ?? null;
    if (client && !eligibleDownloadClient(client, domain, indexer)) {
      client = null;
      clientId = '';
    }
  }

  async function read(reconcile = false) {
    if (!alive || reading || saving || document.hidden || ((uncertain || pending) && !reconcile)) return;
    const write = unresolved.get(key);
    if (write?.writing) {
      notice = 'The previous action is still in progress. Check again when it finishes.';
      return;
    }
    reading = true;
    clearTimeout(timer);
    let ok = true;
    const page = await listSearchCommands(target, commandOffset);
    if (!alive) return;
    if (page.ok) commands = page.data;
    else {
      error = page.error;
      ok = false;
    }
    if (document.hidden) {
      reading = false;
      return;
    }
    const matchingCommands = page.ok ? page.data.items.filter(c => (c.season ?? undefined) === season) : [];
    const id = write?.id ?? selected?.id ?? matchingCommands[0]?.id;
    if (id) {
      const detail = await getSearchCommand(id);
      if (!alive) return;
      if (detail.ok) {
        const command = detail.data;
        if (
          command.id !== id ||
          command.target.media_type !== target.media_type ||
          command.target.id !== target.id ||
          (command.season ?? undefined) !== season
        ) {
          reading = false;
          error = 'The returned search does not match this target. Check search status again.';
          return;
        }
        if (selected?.id !== id) results = null;
        selected = command;
        const receiptSig = `${command.selected_candidate_id ?? ''}:${command.selected_candidate_status ?? ''}`;
        if (reconcile || (receiptSig !== ':' && receiptSig !== lastObservedReceiptSig)) {
          lastObservedReceiptSig = receiptSig;
          onrefreshhistory?.();
        }
        retryMissing = false;
        if (document.hidden) {
          reading = false;
          return;
        }
        if (!(await readOffers(command, reconcile))) ok = false;
      } else if (reconcile && detail.status === 404 && detail.code === 'search_command_not_found') {
        if (pending) {
          retryMissing = true;
          notice = 'No command was found. Retry the same saved request explicitly.';
        } else {
          selected = null;
          results = null;
          notice = 'The selected search is no longer retained.';
        }
      } else {
        error = detail.error;
        ok = false;
      }
    }
    reading = false;
    if (reconcile && ok) {
      uncertain = false;
      error = '';
      if (!retryMissing) {
        unresolved.delete(key);
        pending = null;
        unresolvedWrites.resolve(bannerKey);
        if (selected) notice = 'Search status checked. Review the recorded command and download before another action.';
      }
    }
    if (ok) poll();
  }

  async function start(mode: SearchMode, retry = false) {
    if (reading || saving || uncertain || providerBusy) return;
    if (!retry) {
      if (pending) return;
      if (mode === 'interactive' && !interactiveReady) return;
      if (mode === 'automatic' && !automaticReady) return;
    }
    saving = true;
    clearTimeout(timer);
    error = '';
    notice = '';
    if (!retry) {
      const request: SearchCommandInput = {
        request_id: crypto.randomUUID(),
        mode,
        target,
        ...(season === undefined ? {} : { season }),
        ...(all
          ? {}
          : {
              indexer_id: indexer!.id,
              indexer_revision: indexer!.revision,
            }),
        client_selection:
          !all && clientId && client
            ? { kind: 'explicit', provider_id: client.id, provider_revision: client.revision }
            : { kind: 'default' },
        priority: 'normal',
      };
      pending = request;
      results = null;
      selected = null;
    }
    if (!pending) {
      saving = false;
      poll();
      return;
    }
    const writeKey = key;
    const writeBannerKey = bannerKey;
    const write = { id: pending.request_id, input: pending, writing: true };
    unresolved.set(writeKey, write);
    const response = await createSearchCommand(pending);
    write.writing = false;
    const isUncertain =
      !response.ok && (!response.status || response.status >= 500 || response.code === 'command_conflict');
    if (response.ok || !isUncertain) {
      if (unresolved.get(writeKey) === write) unresolved.delete(writeKey);
      unresolvedWrites.resolve(writeBannerKey);
    }
    if (!alive) return;
    retryMissing = false;
    if (response.ok) {
      selected = response.data;
      notice = 'Search accepted. This is not a download confirmation.';
      pending = null;
    } else {
      error =
        response.code === 'unsupported_season_search'
          ? 'Season packs are unavailable for this numbering. Search by episode instead.'
          : `${response.error}${response.code ? ` (${response.code})` : ''}`;
      uncertain = isUncertain;
      if (uncertain) {
        unresolvedWrites.record({
          key: writeBannerKey,
          requestId: pending.request_id,
          kind: 'search',
          summary: `${mode === 'interactive' ? 'Interactive' : 'Automatic'} search outcome unknown (${domain === 'tv' ? 'TV' : 'Movies'}).`,
          routeHash: currentRouteHash(),
          onReconcile: () => {
            if (alive) void read(true);
          },
        });
      } else {
        pending = null;
      }
    }
    saving = false;
    if (!uncertain && selected) await read();
    else poll();
  }

  async function act(
    action: 'grab' | 'cancel' | 'delete',
    id: string,
    owner = selected,
    grabOverride?: SearchGrabInput,
  ) {
    if (!owner || reading || saving || uncertain || pending) return;
    if (action === 'delete' && !await confirmAction('Remove this search history and its unused offers?')) return;
    selected = owner;
    results = null;
    overrideResultId = null;
    saving = true;
    clearTimeout(timer);
    error = '';
    notice = '';
    const writeKey = key;
    const writeBannerKey = bannerKey;
    const write = { id: selected.id, input: null, writing: true };
    unresolved.set(writeKey, write);
    const response =
      action === 'grab'
        ? await grabSearchResult(id, grabOverride)
        : action === 'delete'
          ? await deleteSearchCommand(id)
          : await cancelSearchCommand(id);
    write.writing = false;
    if (response.ok) {
      if (unresolved.get(writeKey) === write) unresolved.delete(writeKey);
      unresolvedWrites.resolve(writeBannerKey);
    }
    if (!alive) return;
    saving = false;
    if (response.ok) {
      if (action === 'delete') {
        selected = null;
        results = null;
      }
      if (selected && response.data && 'origin' in response.data) {
        selected.selected_candidate_id = response.data.id;
        selected.selected_candidate_status = response.data.status;
      }
      notice =
        action === 'grab'
          ? 'Download selection recorded. Check the receipt for submission and import progress.'
          : action === 'delete'
            ? 'Unused search history removed.'
            : 'Search cancellation recorded.';
      await read();
    } else {
      error = `${response.error}${response.code ? ` (${response.code})` : ''}`;
      uncertain = true;
      unresolvedWrites.record({
        key: bannerKey,
        requestId: selected.id,
        kind: action === 'grab' ? 'grab' : 'search',
        summary:
          action === 'grab'
            ? 'Release grab outcome unknown.'
            : action === 'delete'
              ? 'Search history removal outcome unknown.'
              : 'Search cancellation outcome unknown.',
        routeHash: currentRouteHash(),
        onReconcile: () => {
          if (alive) void read(true);
        },
      });
    }
  }

  async function selectCommand(command: SearchCommand) {
    if (reading || saving || uncertain || pending) return;
    selected = command;
    results = null;
    await read();
  }

  onMount(() => {
    alive = true;
    const write = unresolved.get(key);
    if (write) {
      pending = write.input;
      uncertain = true;
      unresolvedWrites.record({
        key: bannerKey,
        requestId: write.id,
        kind: write.input ? 'search' : 'grab',
        summary: write.input ? 'Search request outcome unknown.' : 'Release action outcome unknown.',
        routeHash: currentRouteHash(),
        onReconcile: () => {
          if (alive) void read(true);
        },
      });
    }
    void Promise.all([loadProviders(), read()]).then(() => {
      if (
        !initialSearch ||
        !alive ||
        document.hidden ||
        write ||
        error ||
        providerError ||
        !providers ||
        !commands
      ) {
        return;
      }
      const sameScopeCommands = commands.items.filter(c => (c.season ?? undefined) === season);
      if (sameScopeCommands.some(active)) return;
      const canAutoRun = initialSearch === 'interactive' ? anyInteractiveKnown : anyAutomaticKnown;
      if (!canAutoRun) return;
      indexerId = 'all';
      chooseIndexer();
      void start(initialSearch);
    });
    const visible = () => {
      clearTimeout(timer);
      if (!document.hidden) void read();
    };
    document.addEventListener('visibilitychange', visible);
    return () => {
      alive = false;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', visible);
    };
  });
</script>

<div class="grab-search">
  {#if providerError}<p role="alert">{providerError}</p>{/if}
  {#if error}<p role="alert" class="error">{tr(error)}</p>{/if}
  {#if uncertain}<p role="alert">{tr('The request may have committed. Check search status before another action.')}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if reading || saving}
    <p role="status">{saving ? tr('Saving search action…') : tr('Reading search status…')}</p>
  {/if}
  {#if latestGrab?.selected_candidate_id}
    <p role="status">
      {tr('Download:')} {latestGrab.selected_candidate_status ?? tr('Awaiting status')}.
      <a href={receiptHash(latestGrab.selected_candidate_id)}>{tr('View receipt')}</a>
    </p>
  {/if}

  <div class="actions">
    <button type="button" disabled={reading || saving} onclick={() => read(true)}>{tr('Check search status')}</button>
  </div>

  <fieldset disabled={providerBusy || reading || saving || uncertain || pending !== null}>
    <legend>{tr('Search providers')}</legend>
    <div class="provider-controls">
      <label>
        {tr('Search indexer')}
        <select bind:value={indexerId} onchange={chooseIndexer}>
          <option value="all">{tr('All enabled indexers')}</option>
          {#if indexer && !providers?.items.some(p => p.id === indexer!.id)}
            <option value={indexer.id}>{indexer.name}</option>
          {/if}
          {#each indexers as provider (provider.id)}
            <option value={provider.id}>{provider.name}</option>
          {/each}
        </select>
      </label>
      <label>
        {tr('Search download client')}
        <select
          disabled={all}
          bind:value={clientId}
          onchange={() => {
            client = providers?.items.find(p => p.id === clientId) ?? knownProviders.find(p => p.id === clientId) ?? null;
          }}
        >
          <option value="">{tr('Default — choose from eligible clients')}</option>
          {#if client && !providers?.items.some(p => p.id === client!.id && eligibleDownloadClient(p, domain, indexer))}
            <option value={client.id}>{client.name}</option>
          {/if}
          {#each providers?.items.filter(p => eligibleDownloadClient(p, domain, indexer)) ?? [] as provider (provider.id)}
            <option value={provider.id}>{provider.name}</option>
          {/each}
        </select>
      </label>
    </div>

    {#if providers && !providers.total}
      <p>{tr('No providers configured.')} <a href={hashFor('indexers')}>{tr('Manage indexers')}</a></p>
    {:else if providers && !indexer && !indexers.length}
      <p>
        {tr('No eligible')} {domain} {tr('search indexers on this page.')}
        <a href={hashFor('indexers')}>{tr('Manage indexers')}</a>
      </p>
    {/if}
    {#if all}
      <p class="muted">{tr('Queries all enabled indexers for this title using each indexer’s default download client.')}</p>
    {/if}
    {#if client && !eligibleDownloadClient(client, domain, indexer)}
      <p role="alert">{tr('The chosen client does not match this indexer. Choose a compatible client or use the default.')}</p>
    {/if}

    <div class="actions">
      {#if providers && providers.total > providers.limit}
        <button type="button" disabled={providers.offset === 0} onclick={() => loadProviders(Math.max(0, providers!.offset - providers!.limit))}>
          {tr('Previous search providers')}
        </button>
        <button type="button" disabled={providers.offset + providers.limit >= providers.total} onclick={() => loadProviders(providers!.offset + providers!.limit)}>
          {tr('Next search providers')}
        </button>
      {/if}
      <button type="button" onclick={() => loadProviders(providers?.offset ?? 0, true)}>
        {tr('Reload search providers')}
      </button>
    </div>

    {#if boundClientId}
      <p>
        {tr('Default selection uses this indexer’s')} {domain} {tr('client preference:')} {boundClientName}{tr('. Selecting a client above overrides that preference.')}
      </p>
    {/if}
    {#if !all && indexerScope(indexer, domain)?.enable_interactive_search === false}
      <p>{tr('Interactive search is disabled for this indexer’s')} {domain} {tr('scope.')}</p>
    {/if}
    {#if !all && indexerScope(indexer, domain)?.enable_automatic_search === false}
      <p>{tr('Automatic search is disabled for this indexer’s')} {domain} {tr('scope.')}</p>
    {/if}

    <div class="actions">
      <button type="button" class="primary" disabled={!interactiveReady} onclick={() => start('interactive')}>
        {tr('Interactive search')}
      </button>
      {#if season === undefined}
        <button type="button" disabled={!automaticReady} onclick={() => start('automatic')}>
          {tr('Search and download best match')}
        </button>
      {/if}
    </div>
  </fieldset>

  {#if pending}
    <p>{tr('Request')} {pending.request_id}</p>
    {#if retryMissing}
      <button type="button" disabled={reading || saving || uncertain} onclick={() => start(pending!.mode, true)}>
        {tr('Retry same search request')}
      </button>
    {/if}
  {/if}

  {#if selected}
    <div class="selected-search">
      <p>
        {tr('Selected search from')} {when(selected.created_at)}: {selected.status}.
        {tr('Attempts')} {selected.attempts}; {selected.fetched} {tr('releases fetched.')}
        <small>{selected.id}</small>
      </p>
      {#if selected.error_code}<p role="alert">{selected.error_code}</p>{/if}
      {#if selected.selected_candidate_error_code || selected.selected_candidate_reasons.length}
        <p role="alert">
          {#if selected.selected_candidate_status === 'rejected'}{tr('Download rejected.')}{/if}
          {selected.selected_candidate_error_code ? eventReason(selected.selected_candidate_error_code) : ''}
          {selected.selected_candidate_reasons.map(eventReason).join('. ')}
          {#if selected.selected_candidate_error_code === 'preexisting_download'}{tr('Open the receipt to adopt it.')}{/if}
        </p>
      {/if}
      {#if selected.selected_candidate_id}
        <p role="status">
          {tr('Download:')} {selected.selected_candidate_status ?? tr('Awaiting status')}.
          <a href={receiptHash(selected.selected_candidate_id)}>{tr('View receipt')}</a>
        </p>
      {/if}
      {#if selected.selected_client_id}
        <p>{tr('Selected client')} {providerLabel(selected.selected_client_name, 'client')}</p>
      {/if}
      {#if selected.selected_client_attempts.length}
        <ol aria-label={tr('Selected download client attempts')}>
          {#each selected.selected_client_attempts as attempt (attempt.ordinal)}
            <li>
              {providerLabel(attempt.client_name, 'client')}: {clientAttemptLabel(attempt.state)} · Round {attempt.selection_round}{attempt.error_code ? ` · ${attempt.error_code}` : ''}
            </li>
          {/each}
        </ol>
      {/if}
      <div class="actions">
        {#if active(selected)}
          <button type="button" disabled={reading || saving || uncertain || pending !== null} onclick={() => act('cancel', selected!.id)}>
            {tr('Cancel selected search')}
          </button>
        {/if}
        {#if !active(selected) && !selected.selected_candidate_id}
          <button type="button" disabled={reading || saving || uncertain || pending !== null} onclick={() => act('delete', selected!.id)}>
            {tr('Remove unused search history')}
          </button>
        {/if}
      </div>

      {#if results}
        {#if resultsTruncated}
          <p role="status" class="muted">{tr('Showing first')} {results.length} / {resultsTotal} {tr('retained releases.')}</p>
        {/if}
        <RankedReleases items={results} {domain} {formats} {history} {historyLoaded} {historyComplete} {historyTotal} {historyError}>
          {#snippet children(result)}
            {@render releaseSummary(result)}
            {#if result.selected_candidate_id}
              <p>{tr('Selected for download.')}</p>
            {:else}
              <p class="muted">{tr('Offer expires')} {formatSeconds(result.expires_at)}.</p>
            {/if}
            {#if result.command.mode === 'interactive' && result.command.status === 'succeeded'}
              {@const grabDisabled = reading || saving || uncertain || pending !== null || result.command.selected_candidate_id !== null || result.expires_at * 1000 <= Date.now()}
              <div class="actions">
                {#if result.decision.disposition === 'accept'}
                  <button type="button" disabled={grabDisabled} onclick={() => act('grab', result.id, result.command)}>
                    {tr('Download')} {result.metadata.title ?? 'release'}
                  </button>
                {:else}
                  <button type="button" disabled={grabDisabled} onclick={() => act('grab', result.id, result.command, { should_override: true })}>
                    {tr('Download anyway')} {result.metadata.title ?? 'release'}
                  </button>
                {/if}
                {#if !result.selected_candidate_id}
                  <button
                    type="button"
                    disabled={grabDisabled}
                    aria-expanded={overrideResultId === result.id}
                    onclick={() => { overrideResultId = overrideResultId === result.id ? null : result.id; }}
                  >
                    {overrideResultId === result.id ? tr('Hide override') : tr('Override match')} for {result.metadata.title ?? 'release'}
                  </button>
                {/if}
              </div>
              {#if overrideResultId === result.id && !grabDisabled}
                <GrabOverrideForm
                  {domain}
                  defaultTarget={target}
                  matchedTarget={result.decision.target}
                  disabled={grabDisabled}
                  onsubmit={overrideInput =>
                    act(
                      'grab',
                      result.id,
                      result.command,
                      result.decision.disposition === 'accept' ? overrideInput : { ...overrideInput, should_override: true },
                    )}
                  oncancel={() => { overrideResultId = null; }}
                />
              {/if}
            {/if}
          {/snippet}
        </RankedReleases>
        {#if !results.length}
          <p>
            {selected.fetch_complete
              ? selected.fetched === 0
                ? tr('No releases found.')
                : tr('No retained offers. Unselected offers expire after 30 minutes.')
              : tr('Results appear after the complete search finishes.')}
          </p>
        {/if}
      {/if}
    </div>
  {/if}

  <details class="search-history">
    <summary>{tr('Search history')}{#if commands} ({commands.items.filter(c => (c.season ?? undefined) === season).length}){/if}</summary>
    {#if commands}
      <ul>
        {#each commands.items.filter(c => (c.season ?? undefined) === season) as command (command.id)}
          <li>
            <button type="button" disabled={reading || saving || uncertain || pending !== null} onclick={() => selectCommand(command)}>
              {command.mode} {tr('search ·')} {command.status} · {when(command.created_at)}
            </button>
            <small>{command.id}</small>
          </li>
        {:else}
          <li>{tr('No saved searches for this target on this page.')}</li>
        {/each}
      </ul>
      {#if commands.total > commands.limit || commandOffset > 0}
        <div class="actions">
          <button type="button" disabled={reading || saving || uncertain || pending !== null || commandOffset === 0} onclick={() => { commandOffset = Math.max(0, commandOffset - 25); void read(); }}>
            {tr('Previous searches')}
          </button>
          <button type="button" disabled={reading || saving || uncertain || pending !== null || commandOffset + commands.limit >= commands.total} onclick={() => { commandOffset += 25; void read(); }}>
            {tr('Next searches')}
          </button>
        </div>
      {/if}
    {/if}
  </details>
</div>

<style>
  .grab-search { margin-top: .5rem; }
  .provider-controls { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 14rem), 1fr)); gap: .65rem; }
  small { display: block; color: var(--muted, #485f72); }
  li, p, button { overflow-wrap: anywhere; }
  fieldset { margin-top: .75rem; min-width: 0; border: 1px solid #cbd5de; padding: .85rem; display: grid; gap: .6rem; }
  label, select, button { min-width: 0; max-width: 100%; }
  .actions { display: flex; flex-wrap: wrap; gap: .5rem; margin: .5rem 0; }
  .selected-search { margin-top: 1rem; }
  .search-history { margin-top: 1rem; border-top: 1px solid #dce3e9; padding-top: .6rem; }
  li { margin: .5rem 0; }
  a { color: var(--link, #194a8e); text-underline-offset: .15em; }
</style>
