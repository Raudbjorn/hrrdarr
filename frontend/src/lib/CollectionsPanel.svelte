<script lang="ts">
  import { useTranslation } from './i18n';
  import { confirmUnload } from './confirmation';

  const tr = useTranslation();
  // Movie collections: browse, monitor, edit the add-policy and refresh from the metadata service.
  // Superseded reads are ignored, writes are serialised through one write state, and the
  // refresh poll never overlaps itself and stops on unmount.
  import { onMount } from 'svelte';
  import type { CollectionPatch, CollectionRefreshCommand, MovieCollection, QualityProfileSummary, RootFolder, Tag } from './api.generated';
  import type { Result, SettingsWriteState } from './api';
  import {
    addImportListExclusion, bulkUpdateCollections, deleteImportListExclusion, getCollection, getCollectionRefresh, listCollectionRefreshes, listCollections, listQualityProfiles,
    listRootFolders, listTags, startCollectionRefresh, updateCollection,
  } from './api';
  import {
    AVAILABILITIES, AVAILABILITY_LABELS, POLL_INTERVAL_MS, POLL_MAX_MS, countsLabel, membersLoaded, draftDirty, draftOf, isActive, lastSyncLabel,
    libraryMonitorPatch, listQuery, monitorPatch, pageCount, nextSearchPollDelay, pendingSearchesLabel, policyPatch, policySummary, refreshSummary, SEARCH_POLL_MIN_MS, searchesOutstanding, searchRequestText, visibleSelection, statusText, toggleId,
    artworkSrc, downloadedPercent, exclusionAction, exclusionInput, memberStateText, progressLabel, ratingsLabel, titleLines,
    type MonitorFilter, type PolicyDraft,
  } from './collections-view';
  import ArtworkImage from './ArtworkImage.svelte';
  import CollectionBulkSettings from './CollectionBulkSettings.svelte';
  import { thumbnailPath } from './artwork';
  import type { CollectionMovie } from './api.generated';

  // A collection another workspace asked to open; taken once, so a later visit starts normally.
  let { target = null, ontaken, onadd }: { onadd:(collection:MovieCollection,movie:CollectionMovie)=>void; target?: number | null; ontaken?: () => void } = $props();
  const LOOKUP_MAX_PAGES = 10;

  let items = $state<MovieCollection[]>([]), total = $state(0), page = $state(0);
  let filter = $state<MonitorFilter>('all'), queryText = $state(''), appliedText = $state('');
  let loading = $state(false), loadedOnce = $state(false), listError = $state('');
  let selected = $state<number[]>([]);
  let profiles = $state<QualityProfileSummary[]>([]), roots = $state<RootFolder[]>([]), tags = $state<Tag[]>([]), lookupError = $state('');
  let detailId = $state<number | null>(null), detail = $state<MovieCollection | null>(null), detailLoading = $state(false), detailError = $state('');
  let draft = $state<PolicyDraft>({ qualityProfileId: '', rootFolderId: '', minimumAvailability: '', searchOnAdd: false, tagIds: [] });
  let write = $state<SettingsWriteState>('idle'), writeError = $state(''), notice = $state('');
  let refresh = $state<CollectionRefreshCommand | null>(null), refreshError = $state(''), refreshStarting = $state(false), watching = $state(false);
  // Bumped when a refresh finishes: it may have recorded artwork, so images that failed retry.
  let artworkAttempt = $state(0);
  let searchPollError = $state('');
  // Artwork routes may answer 404 until artwork is cached; a failed source falls back to text.
  let listVersion = 0, detailVersion = 0, pollTimer: ReturnType<typeof setTimeout> | undefined, pollVersion = 0, alive = true;

  const profileNames = $derived(new Map(profiles.map(p => [p.id, p.name] as [number, string])));
  const pages = $derived(pageCount(total));
  const idle = $derived(write === 'idle');
  const refreshRunning = $derived(refreshStarting || watching);
  const dirty = $derived(detail !== null && draftDirty(draft, detail));
  const members = $derived(detail?.movies ?? []);
  const inLibrary = $derived(members.filter(m => m.movie_id !== null));
  const missing = $derived(members.filter(m => m.movie_id === null));

  async function loadAll<T>(fetchPage: (offset: number) => Promise<Result<{ items: T[]; total: number }>>): Promise<Result<T[]>> {
    const out: T[] = [];
    for (let i = 0; i < LOOKUP_MAX_PAGES; i++) {
      const result = await fetchPage(out.length);
      if (!result.ok) return result;
      out.push(...result.data.items);
      if (out.length >= result.data.total || result.data.items.length === 0) break;
    }
    return { ok: true, data: out };
  }
  async function loadLookups() {
    lookupError = '';
    const [p, r, t] = await Promise.all([loadAll(o => listQualityProfiles('movies', o)), loadAll(o => listRootFolders('movies', o)), listTags('movies')]);
    if (!alive) return;
    if (p.ok) profiles = p.data; else lookupError = `Quality profiles could not be loaded: ${p.error}`;
    if (r.ok) roots = r.data; else lookupError ||= `Root folders could not be loaded: ${r.error}`;
    if (t.ok) tags = t.data; else lookupError ||= `Tags could not be loaded: ${t.error}`;
  }

  async function loadList() {
    const version = ++listVersion;
    loading = true; listError = '';
    const result = await listCollections(listQuery(filter, appliedText, page));
    if (!alive || version !== listVersion) return;
    loading = false;
    if (!result.ok) { listError = `Collections could not be loaded: ${result.error}`; return; }
    if (result.data.items.length === 0 && result.data.total > 0 && page > 0) { page = pageCount(result.data.total) - 1; void loadList(); return; }
    items = result.data.items; total = result.data.total; loadedOnce = true;
    selected = visibleSelection(selected, items);
  }

  async function loadDetail(id: number, resetDraft: boolean) {
    const version = ++detailVersion;
    detailLoading = true; detailError = '';
    const result = await getCollection(id);
    if (!alive || version !== detailVersion) return;
    detailLoading = false;
    if (!result.ok) { detailError = `Collection could not be loaded: ${result.error}`; return; }
    detail = result.data;
    if (resetDraft) draft = draftOf(result.data);
  }
  function openDetail(id: number) {
    if (detailId === id) { detailId = null; detail = null; ++detailVersion; detailLoading = false; return; }
    detailId = id; detail = null; writeError = ''; notice = '';
    void loadDetail(id, true);
  }
  async function reloadAfterWrite(resetDraft: boolean) {
    const jobs = [loadList()];
    if (detailId !== null) jobs.push(loadDetail(detailId, resetDraft));
    await Promise.all(jobs);
  }

  /** Runs one write; HTTP rejections show the server message, transport failures leave the outcome uncertain. */
  async function doWrite<T>(run: () => Promise<Result<T>>, done: string, resetDraft = false): Promise<boolean> {
    if (write !== 'idle') return false;
    write = 'busy'; writeError = ''; notice = '';
    const result = await run();
    if (!alive) return false;
    if (!result.ok) {
      writeError = result.error;
      if (result.status === undefined) { write = 'uncertain'; writeError = `Write outcome unknown (${result.error}). Reload collections and check before writing again.`; }
      else write = 'idle';
      if (result.status !== undefined) await reloadAfterWrite(false);
      return false;
    }
    // Keep the editor locked until readback has replaced the submitted draft.
    await reloadAfterWrite(resetDraft);
    if (!alive) return false;
    write = 'idle'; notice = done;
    return true;
  }
  async function reconcile() {
    writeError = ''; notice = '';
    await reloadAfterWrite(true);
    if (listError === '' && detailError === '') write = 'idle';
  }

  const toggleMonitor = async (c: MovieCollection, on: boolean, input: HTMLInputElement) => {
    const ok = await doWrite(() => updateCollection(c.id, monitorPatch(on)), `${c.title} ${on ? 'monitored' : 'unmonitored'}.`);
    if (!ok && alive) input.checked = c.monitored;
  };
  const savePolicy = () => detail && doWrite(() => updateCollection(detail!.id, policyPatch(draft)), 'Collection settings saved.', true);
  const monitorLibrary = (on: boolean) => detail && doWrite(() => updateCollection(detail!.id, libraryMonitorPatch(on)), on ? 'Library movies monitored.' : 'Library movies unmonitored.');
  // Exclusion editor: import-list exclusions keep a member out of automatic additions. Imported
  // (snapshot) exclusions have no edit API and are shown read-only.
  const exclude = (m: CollectionMovie) => {
    const input = exclusionInput(m);
    return input ? doWrite(() => addImportListExclusion(input), `${m.title} excluded from automatic additions.`) : undefined;
  };
  const unexclude = (m: CollectionMovie, id: number) => doWrite(() => deleteImportListExclusion(id), `Exclusion removed for ${m.title}.`);
  const bulk = (on: boolean) => {
    const ids = [...selected], patch: CollectionPatch = monitorPatch(on);
    return doWrite(() => bulkUpdateCollections(ids, patch), `${ids.length} collection${ids.length === 1 ? '' : 's'} ${on ? 'monitored' : 'unmonitored'}.`);
  };

  function saveBulkSettings(patch: CollectionPatch) {
    const ids = [...selected];
    const refreshDraft = detailId !== null && ids.includes(detailId);
    return doWrite(() => bulkUpdateCollections(ids, patch), `Saved settings for ${ids.length} selected collection${ids.length === 1 ? '' : 's'}.`, refreshDraft);
  }

  function applyFilter(event?: Event) {
    event?.preventDefault();
    appliedText = queryText; page = 0; selected = [];
    void loadList();
  }
  function goTo(next: number) { page = Math.min(Math.max(0, next), pages - 1); void loadList(); }
  const setSelected = (id: number, on: boolean) => { selected = toggleId(selected, id, on); };
  const allSelected = $derived(items.length > 0 && items.every(i => selected.includes(i.id)));
  const selectAll = (on: boolean) => { selected = on ? items.map(i => i.id) : []; };

  // Refresh command: single in-flight poll, rescheduled only after the previous read finishes.
  function stopPolling() { ++pollVersion; clearTimeout(pollTimer); pollTimer = undefined; watching = false; }
  function watch(initial: CollectionRefreshCommand) {
    stopPolling();
    const version = pollVersion, deadline = Date.now() + POLL_MAX_MS;
    refresh = initial; watching = isActive(initial.status);
    const settle = (cmd: CollectionRefreshCommand) => { watching = false; refresh = cmd; artworkAttempt += 1; void reloadAfterWrite(false); };
    if (!watching) return;
    const tick = async () => {
      const result = await getCollectionRefresh(initial.id);
      if (!alive || version !== pollVersion) return;
      if (!result.ok) { refreshError = `Refresh status could not be read: ${result.error}`; watching = false; return; }
      refreshError = '';
      if (!isActive(result.data.status)) { settle(result.data); return; }
      refresh = result.data;
      if (Date.now() >= deadline) { watching = false; refreshError = 'Still running; stopped watching. Reload to check again.'; return; }
      pollTimer = setTimeout(tick, POLL_INTERVAL_MS);
    };
    pollTimer = setTimeout(tick, POLL_INTERVAL_MS);
  }
  async function startRefresh(collectionId?: number) {
    if (refreshRunning) return;
    refreshStarting = true; refreshError = '';
    const result = await startCollectionRefresh(collectionId);
    if (!alive) return;
    refreshStarting = false;
    if (!result.ok) { refreshError = result.code === 'command_conflict' ? 'Another collection refresh is active. Try again when it finishes.' : `Refresh could not be started: ${result.error}`; return; }
    watch(result.data);
  }
  async function resumeRefresh() {
    const result = await listCollectionRefreshes(1);
    if (!alive || !result.ok) return;
    const latest = result.data.items[0];
    if (latest && isActive(latest.status)) watch(latest);
  }

  // Search-on-add progress: re-read the list and the open collection while searches are
  // outstanding, backing off from 2 s to 30 s; stops at zero or on unmount (effect cleanup).
  // The settings draft is never reset, writes own their readback, and a newer load wins.
  async function pollSearchProgress() {
    if (write !== 'idle') return;
    const listAt = listVersion, detailAt = detailVersion, id = detailId;
    const [list, one] = await Promise.all([
      listCollections(listQuery(filter, appliedText, page)),
      id === null ? Promise.resolve(null) : getCollection(id),
    ]);
    if (!alive || write !== 'idle') return;
    const failure = !list.ok ? list.error : one && !one.ok ? one.error : '';
    searchPollError = failure ? `Search progress could not be refreshed (${failure}); trying again.` : '';
    if (list.ok && listAt === listVersion) { items = list.data.items; total = list.data.total; selected = visibleSelection(selected, items); }
    if (one?.ok && detailAt === detailVersion && detailId === id) detail = one.data;
  }
  const outstanding = $derived(searchesOutstanding(detail, items));
  $effect(() => {
    if (!outstanding) { searchPollError = ''; return; }
    let delay = SEARCH_POLL_MIN_MS, timer: ReturnType<typeof setTimeout> | undefined, stopped = false;
    const tick = async () => {
      await pollSearchProgress();
      if (stopped || !alive) return;
      delay = nextSearchPollDelay(delay);
      timer = setTimeout(tick, delay);
    };
    timer = setTimeout(tick, delay);
    return () => { stopped = true; clearTimeout(timer); };
  });

  onMount(() => {
    void loadList(); void loadLookups(); void resumeRefresh();
    if (target !== null) { openDetail(target); ontaken?.(); }
    return () => { alive = false; ++listVersion; ++detailVersion; stopPolling(); };
  });
</script>
<svelte:window onbeforeunload={event => confirmUnload(event, dirty || write !== 'idle')} />

<section aria-label={tr("Collections")} aria-busy={loading}>
  <h2>{tr("Collections")}</h2>
  <p>{tr("Movie collections group related movies. Monitoring a collection needs a quality profile, a root folder and a minimum availability; it adds missing movies marked in cinemas or released by a complete refresh from the past 15 days. Refresh again for newer release information. A refresh also updates collection artwork. Excluding a movie keeps collections and import lists from adding it. With “Search on add”, each movie a collection adds is searched automatically on every enabled movie indexer, using the same availability and delay rules as other background searches; a search that cannot start yet keeps retrying and shows why.")}</p>

  <div role="group" aria-label={tr("Refresh collections")}>
    <button onclick={() => startRefresh()} disabled={refreshRunning}>{tr("Refresh collections")}</button>
    {#if refreshStarting}<p role="status">{tr("Starting refresh…")}</p>{/if}
    {#if refresh}<p role="status" aria-live="polite" data-refresh-status={refresh.status}>{refreshSummary(refresh)}{#if watching} {tr("Checking again every")} {POLL_INTERVAL_MS / 1000} s.{/if}</p>{/if}
    {#if refreshError}<p role="alert">{refreshError}</p>{/if}
  </div>

  <form role="search" aria-label="Filter collections" onsubmit={applyFilter}>
    <label>Search collections <input type="search" bind:value={queryText} maxlength="100" /></label>
    <label>{tr("Show")}
      <select bind:value={filter} onchange={() => applyFilter()}>
        <option value="all">{tr("All collections")}</option><option value="monitored">{tr("Monitored")}</option><option value="unmonitored">{tr("Unmonitored")}</option>
      </select>
    </label>
    <button>{tr("Search")}</button>
  </form>

  {#if lookupError}<p role="alert">{lookupError}</p>{/if}
  {#if searchPollError}<p role="status" aria-live="polite">{searchPollError}</p>{/if}
  {#if writeError}<p role="alert">{writeError}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if write === 'busy'}<p role="status">{tr("Saving…")}</p>{/if}
  {#if write === 'uncertain'}<button onclick={reconcile}>{tr("Reload collections")}</button>{/if}

  <div role="group" aria-label={tr("Bulk actions")}>
    <label><input type="checkbox" checked={allSelected} disabled={items.length === 0} onchange={e => selectAll(e.currentTarget.checked)} /> {tr("Select all on this page")}</label>
    <button disabled={!idle || selected.length === 0} onclick={() => bulk(true)}>{tr("Monitor selected")}</button>
    <button disabled={!idle || selected.length === 0} onclick={() => bulk(false)}>{tr("Unmonitor selected")}</button>
    <span>{selected.length} selected</span>
    {#if selected.length > 0}
      {#key selected.join(',')}
        <CollectionBulkSettings {profiles} {roots} count={selected.length} disabled={!idle || loading || !!listError || detailLoading}
          conflict={dirty && detailId !== null && selected.includes(detailId)} onsave={saveBulkSettings} />
      {/key}
    {/if}
  </div>

  {#if loading && !loadedOnce}<p role="status">{tr("Loading collections…")}</p>{/if}
  {#if listError}<p role="alert">{listError} <button onclick={loadList}>{tr("Retry loading collections")}</button></p>{/if}
  {#if loadedOnce && !listError}
    {#if items.length === 0}
      <p role="status">{appliedText || filter !== 'all' ? tr('No collections match this filter.') : tr('No collections yet. Collections appear as movies with collection metadata are added or refreshed.')}</p>
    {:else}
      <ul aria-label={tr("Collection list")}>
        {#each items as c (c.id)}
          <li>
            <input type="checkbox" aria-label={tr('Select {0}', { 0: c.title })} checked={selected.includes(c.id)} onchange={e => setSelected(c.id, e.currentTarget.checked)} />
            {#if artworkSrc(c.poster)}<span class="thumb"><ArtworkImage path={thumbnailPath(artworkSrc(c.poster))} attempt={artworkAttempt} alt="" fallback="" /></span>{/if}
            <strong>{c.title}</strong>{#if c.translated_title}<span class="secondary"> ({c.translated_title})</span>{/if}
            <label><input type="checkbox" aria-label={tr('Monitor {0}', { 0: c.title })} checked={c.monitored} disabled={!idle} onchange={e => toggleMonitor(c, e.currentTarget.checked, e.currentTarget)} /> {tr("Monitored")}</label>
            <span>{countsLabel(c)}</span>
            {#if membersLoaded(c)} · <span>{progressLabel(c.progress)}</span>
            {:else if c.tmdb_id !== null}
              <button aria-label={tr('Refresh {0}', { 0: c.title })} disabled={refreshRunning} onclick={() => startRefresh(c.id)}>{tr("Refresh")}</button>
            {/if}{#if c.searches_pending > 0} · <span>{pendingSearchesLabel(c)}</span>{/if} · <span>{lastSyncLabel(c.last_info_sync)}</span> · <span>{policySummary(c, profileNames)}</span>
            <button aria-expanded={detailId === c.id} onclick={() => openDetail(c.id)}>{detailId === c.id ? tr('Hide') : tr('Details for')} {c.title}</button>
          </li>
        {/each}
      </ul>
      <nav aria-label={tr("Collection pages")}>
        <button disabled={page === 0 || loading} onclick={() => goTo(page - 1)}>{tr("Previous page")}</button>
        <span>{tr("Page")} {page + 1} of {pages} ({total} collection{total === 1 ? '' : 's'})</span>
        <button disabled={page + 1 >= pages || loading} onclick={() => goTo(page + 1)}>{tr("Next page")}</button>
      </nav>
    {/if}
  {/if}

  {#if detailId !== null}
    <section aria-label={tr("Collection details")}>
      {#if detailLoading && !detail}<p role="status">{tr("Loading collection…")}</p>{/if}
      {#if detailError}<p role="alert">{detailError} <button onclick={() => loadDetail(detailId!, true)}>{tr("Retry loading collection")}</button></p>{/if}
      {#if detail}
        {@const percent = downloadedPercent(detail.progress)}
        <div class="collection-head">
          <span class="poster"><ArtworkImage path={artworkSrc(detail.poster)} attempt={artworkAttempt} alt={tr('{0} poster', { 0: detail.title })} fallback="No poster" /></span>
          <div>
            <h3>{detail.translated_title ?? detail.title}</h3>
            {#if detail.translated_title}<p class="secondary">{detail.title}</p>{/if}
            {#if detail.overview}<p>{detail.overview}</p>{/if}
            <p>{detail.monitored ? tr('Monitored') : tr('Not monitored')} · {countsLabel(detail)}{#if detail.searches_pending > 0} · {pendingSearchesLabel(detail)}{/if} · {lastSyncLabel(detail.last_info_sync)}</p>
            {#if membersLoaded(detail)}
            <div class="progress" role="group" aria-label={tr("Collection progress")}>
              <progress max="100" value={percent} aria-label={tr('{0}% of this collection downloaded', { 0: percent })}>{percent}%</progress>
              <span data-collection-progress>{progressLabel(detail.progress)}</span>
            </div>
            {/if}
          </div>
        </div>

        <form aria-label={tr("Collection settings")} onsubmit={e => { e.preventDefault(); void savePolicy(); }}>
          <fieldset disabled={!idle}>
            <legend>{tr("Add policy")}</legend>
            <label>{tr("Quality profile")}
              <select bind:value={draft.qualityProfileId}><option value="">{tr("Not set")}</option>{#each profiles as p (p.id)}<option value={String(p.id)}>{p.name}</option>{/each}</select>
            </label>
            <label>{tr("Root folder")}
              <select bind:value={draft.rootFolderId}><option value="">{tr("Not set")}</option>{#each roots as r (r.id)}<option value={String(r.id)}>{r.path}</option>{/each}</select>
            </label>
            <label>{tr("Minimum availability")}
              <select bind:value={draft.minimumAvailability}><option value="">{tr("Not set")}</option>{#each AVAILABILITIES as a}<option value={a}>{AVAILABILITY_LABELS[a]}</option>{/each}</select>
            </label>
            <label><input type="checkbox" bind:checked={draft.searchOnAdd} /> {tr("Search on add (each movie this collection adds is searched automatically)")}</label>
            <fieldset>
              <legend>{tr("Tags applied to added movies")}</legend>
              {#each tags as t (t.id)}
                <label><input type="checkbox" checked={draft.tagIds.includes(t.id)} onchange={e => { draft.tagIds = toggleId(draft.tagIds, t.id, e.currentTarget.checked); }} /> {t.label}</label>
              {:else}<span>{tr("No movie tags exist.")}</span>{/each}
            </fieldset>
            <button disabled={!dirty}>{tr("Save settings")}</button>
            {#if dirty}<span role="status">{tr("Unsaved changes")}</span>{/if}
          </fieldset>
        </form>

        <div role="group" aria-label={tr("Library movie monitoring")}>
          <button disabled={!idle} onclick={() => monitorLibrary(true)}>Monitor library movies</button>
          <button disabled={!idle} onclick={() => monitorLibrary(false)}>{tr("Unmonitor library movies")}</button>
          <span>{tr("One-shot: changes monitoring of this collection's movies already in the library.")}</span>
        </div>

        {#snippet memberFacts(m: CollectionMovie)}
          {@const lines = titleLines(m)}
          {@const action = exclusionAction(m)}
          <span class="member-poster"><ArtworkImage path={thumbnailPath(artworkSrc(m.poster))} attempt={artworkAttempt} alt="" fallback="No poster" /></span>
          <div class="member-body">
            <span><strong>{lines.primary}</strong>{m.year ? ` (${m.year})` : ''}</span>
            {#each lines.secondary as line}<span class="secondary"> · {line}</span>{/each}
            <span data-member-state={m.state}> · {memberStateText(m.state)}</span>
            {#if m.movie_id !== null} {tr("· movie")} {m.movie_id} · {m.monitored ? 'monitored' : 'unmonitored'}{#if m.search_request} · {searchRequestText(m.search_request)}{/if}
            {:else} {tr("· not in library ·")} {m.release_status?.replace('_', ' ') ?? 'release unknown'}{/if}
            {#if m.certification}<span> {tr("· Rated")} {m.certification}</span>{/if}
            {#if m.ratings.length}<span class="ratings"> · {ratingsLabel(m.ratings)}</span>{/if}
            {#if m.overview}<p class="overview">{m.overview}</p>{/if}
            {#if m.movie_id === null && m.state === 'available' && m.tmdb_id}
              <p><button type="button" disabled={!idle || dirty} onclick={()=>onadd(detail!,m)}>{tr("Add")} {m.title}</button>
              {#if dirty}{tr("Save or discard collection changes before adding a movie.")}{/if}</p>
            {:else if m.state === 'announced'}
              <p>{tr("Not available to add until it reaches cinemas or is released.")}</p>
            {:else if m.state === 'unknown' || (m.state === 'available' && !m.tmdb_id)}
              <p>Refresh the collection to check the release and movie ID before adding.</p>
            {/if}
            {#if action.kind === 'remove'}
              <p><span>{tr("Excluded from automatic additions.")}</span> <button type="button" disabled={!idle} onclick={() => unexclude(m, action.id)}>{tr("Remove exclusion for")} {m.title}</button></p>
            {:else if action.kind === 'imported'}
              <p><span>{tr("Excluded by an imported Radarr exclusion; it cannot be edited here.")}</span></p>
            {:else if action.kind === 'add' && m.movie_id === null}
              <p><button type="button" disabled={!idle} onclick={() => exclude(m)}>{tr("Exclude")} {m.title}</button></p>
            {/if}
          </div>
        {/snippet}
        {#if !membersLoaded(detail)}
          <h4>{tr("Known movies")}</h4>
          <ul class="members" aria-label={tr("Known movies")}>
            {#each members as m (m.metadata_id)}<li data-member-tmdb={m.tmdb_id}>{@render memberFacts(m)}</li>{:else}<li>{tr("No movies loaded yet.")}</li>{/each}
          </ul>
        {:else}
        <h4>{tr("In library (")}{inLibrary.length})</h4>
        <ul class="members" aria-label={tr("Movies in library")}>
          {#each inLibrary as m (m.metadata_id)}<li data-member-tmdb={m.tmdb_id}>{@render memberFacts(m)}</li>{:else}<li>{tr("None of this collection's movies are in the library.")}</li>{/each}
        </ul>
        <h4>{tr("Missing (")}{missing.length})</h4>
        <ul class="members" aria-label={tr("Missing movies")}>
          {#each missing as m (m.metadata_id)}<li data-member-tmdb={m.tmdb_id}>{@render memberFacts(m)}</li>{:else}<li>{tr("No missing movies.")}</li>{/each}
        </ul>
        {/if}
      {/if}
    </section>
  {/if}
</section>

<style>
  .thumb { display: inline-block; width: 2rem; height: 3rem; vertical-align: middle; border-radius: .2rem; overflow: hidden; }
  .collection-head { display: flex; gap: 1rem; align-items: flex-start; }
  .collection-head > div { min-width: 0; overflow-wrap: anywhere; }
  .poster { display: block; width: 6rem; height: 9rem; flex: 0 0 6rem; border-radius: .25rem; overflow: hidden; }
  .progress { display: flex; gap: .5rem; align-items: center; flex-wrap: wrap; }
  .members { list-style: none; padding: 0; display: grid; gap: .75rem; }
  .members li { display: flex; gap: .75rem; align-items: flex-start; min-width: 0; }
  .member-poster { display: block; width: 3rem; height: 4.5rem; flex: 0 0 3rem; border-radius: .2rem; overflow: hidden; }
  .member-body { min-width: 0; overflow-wrap: anywhere; }
  .member-body p { margin-block: .25rem; }
  .secondary, .ratings { color:var(--muted, #526574); }
</style>
