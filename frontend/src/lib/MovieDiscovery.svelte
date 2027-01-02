<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { onDestroy, onMount } from 'svelte';
  import type {
    ApiPage,
    DiscoveryMovie,
    DiscoveryPage,
    DiscoveryRefreshCommand,
    DiscoverySort,
    MinimumAvailability,
    QualityProfilePage,
    RootFolder,
    Tag,
  } from './api.generated';
  import {
    applyDiscovery,
    discoverMovies,
    getDiscoveryRefresh,
    listQualityProfiles,
    listRootFolders,
    listTags,
    startDiscoveryRefresh,
  } from './api';
  import { hashFor, libraryHash } from './routes';
  import ArtworkImage from './ArtworkImage.svelte';
  import { thumbnailPath } from './artwork';
  import DiscoveryFiltersBar from '../features/discovery/DiscoveryFiltersBar.svelte';
  import DiscoveryAddModal from '../features/discovery/DiscoveryAddModal.svelte';
  import DiscoveryExcludeModal from '../features/discovery/DiscoveryExcludeModal.svelte';
  import {
    ALL_SOURCES,
    AVAILABILITY_LABELS,
    DISCOVERY_SORTS,
    MAX_BATCH,
    PAGE_SIZE,
    REFRESH_POLL_MAX_MS,
    REFRESH_POLL_MS,
    SOURCES,
    batchFor,
    canSearch,
    defaultsPreview,
    emptyDiscoveryFilter,
    filterToQuery,
    formatDiscoveryDate,
    formatDiscoveryRating,
    formatDiscoveryStatus,
    freshnessLabel,
    hasDiscoveryFilter,
    loadDiscoveryLayout,
    posterPath,
    refreshActive,
    saveDiscoveryLayout,
    sourceBadges,
    type AddDefaults,
    type DiscoveryCustomFilter,
    type DiscoveryLayout,
    type SourceFilter,
  } from './discovery-view';

  const tr = useTranslation();

  let page = $state<DiscoveryPage | null>(null);
  let roots = $state<ApiPage<RootFolder> | null>(null), profiles = $state<QualityProfilePage | null>(null), tags = $state<Tag[]>([]);
  let root = $state<number | null>(null), profile = $state<number | null>(null), tagIds = $state<number[]>([]);
  let availability = $state<MinimumAvailability>('released'), monitored = $state(true), searchOnAdd = $state(false);
  let search = $state(''), term = $state(''), sort = $state<DiscoverySort>('title');
  let descending = $state<boolean | undefined>(undefined);
  let layout = $state<DiscoveryLayout>(loadDiscoveryLayout());
  let customFilter = $state<DiscoveryCustomFilter>(emptyDiscoveryFilter());
  let sources = $state<SourceFilter>({ ...ALL_SOURCES });
  let checked = $state<number[]>([]);
  let loading = $state(false), saving = $state(false), refreshing = $state(false), readingRoots = $state(false), readingProfiles = $state(false);
  let failure = $state(''), notice = $state(''), rootError = $state(''), profileError = $state(''), tagError = $state(''), refreshError = $state('');
  let added = $state<number[]>([]);
  let addModal = $state<ReturnType<typeof DiscoveryAddModal>>();
  let excludeModal = $state<ReturnType<typeof DiscoveryExcludeModal>>();
  // Bumped when a refresh settles, so posters that failed before it are tried again.
  let artworkAttempt = $state(0);
  let now = $state(Math.floor(Date.now() / 1000));
  let stopped = false, followed = '';
  const busy = $derived(loading || saving);
  const selected = $derived(page?.items.filter(item => checked.includes(item.tmdb_id)) ?? []);
  const directory = $derived(roots?.items.find(item => item.id === root)?.path);
  const defaults = $derived<AddDefaults>({
    root,
    rootPath: directory,
    profile,
    profileName: profiles?.items.find(item => item.id === profile)?.name,
    monitored,
    availability,
    tags: tagIds,
    tagLabels: new Map(tags.map(tag => [tag.id, tag.label])),
    search: searchOnAdd,
  });
  const preview = $derived(defaultsPreview(defaults));
  const noSource = $derived(SOURCES.every(({ key }) => !sources[key]));
  const currentSortMeta = $derived(DISCOVERY_SORTS.find(entry => entry.value === sort) ?? DISCOVERY_SORTS[0]);
  const effectiveDescending = $derived(descending ?? currentSortMeta.defaultDescending);

  function setLayout(next: DiscoveryLayout) {
    layout = next;
    saveDiscoveryLayout(next);
  }

  // Later pages carry the first page's feed revision; a refresh in between restarts from page one.
  // With every source off nothing is shown or selectable; turning one on again reloads.
  async function load(offset = 0) {
    if (busy) return;
    if (noSource) { page = null; checked = []; return; }
    loading = true;
    checked = [];
    failure = '';
    const revision = offset > 0 ? page?.feed.revision : undefined;
    const result = await discoverMovies({
      q: term,
      sort,
      ...(descending !== undefined ? { descending } : {}),
      offset,
      limit: PAGE_SIZE,
      ...sources,
      ...filterToQuery(customFilter),
      revision,
    });
    loading = false;
    now = Math.floor(Date.now() / 1000);
    if (!result.ok) {
      page = null;
      failure = result.error;
      if (result.code === 'discovery_feed_changed') {
        failure = 'Suggestions were refreshed while you browsed. Showing the first page again.';
        void load();
      }
      return;
    }
    page = result.data;
    // A refresh queued elsewhere (another tab, a compatibility read) is followed like our own.
    // Each command is followed once, so one that outlives the poll window is not polled forever.
    const active = page.feed.refresh;
    if (active && refreshActive(page.feed) && !refreshing && active.id !== followed) void watch(active);
  }
  async function loadRoots(offset = 0) {
    readingRoots = true; rootError = ''; root = null;
    const result = await listRootFolders('movies', offset);
    readingRoots = false;
    if (result.ok) roots = result.data;
    else { roots = null; rootError = result.error; }
  }
  async function loadProfiles(offset = 0) {
    readingProfiles = true; profileError = ''; profile = null;
    const result = await listQualityProfiles('movies', offset);
    readingProfiles = false;
    if (result.ok) profiles = result.data;
    else { profiles = null; profileError = result.error; }
  }
  async function loadTags() {
    tagError = '';
    const result = await listTags('movies');
    if (result.ok) tags = result.data;
    else { tags = []; tagError = result.error; }
  }
  async function refreshFeed() {
    if (refreshing) return;
    refreshing = true; refreshError = '';
    const started = await startDiscoveryRefresh();
    if (!started.ok) { refreshing = false; refreshError = started.error; return; }
    await watch(started.data);
  }
  // Polls one refresh command until it settles or the poll window ends, then reloads the feed.
  async function watch(command: DiscoveryRefreshCommand) {
    refreshing = true; refreshError = ''; followed = command.id;
    const deadline = Date.now() + REFRESH_POLL_MAX_MS;
    while (!stopped && refreshActive({ refresh: command }) && Date.now() < deadline) {
      await new Promise(resolve => setTimeout(resolve, REFRESH_POLL_MS));
      const next = await getDiscoveryRefresh(command.id);
      if (!next.ok) { refreshError = next.error; break; }
      command = next.data;
    }
    refreshing = false;
    if (stopped) return;
    artworkAttempt += 1;
    if (command.status === 'failed') refreshError = 'Suggestions could not be refreshed. The metadata service was unavailable; earlier suggestions are kept.';
    else if (refreshActive({ refresh: command }) && !refreshError) refreshError = 'The refresh is still running. Reload discovery later to see new suggestions.';
    await load();
  }
  function toggleSource(key: keyof SourceFilter, on: boolean) {
    sources = { ...sources, [key]: on };
    queueMicrotask(() => load());
  }
  async function submitBatch(
    action: 'add' | 'exclude',
    movies: DiscoveryMovie[],
    addDefaults: AddDefaults,
  ): Promise<{ ok: true } | { ok: false; error: string; invalidated: boolean }> {
    if (busy || !page) {
      return {
        ok: false,
        error: tr('Discovery suggestions need to be refreshed before retrying.'),
        invalidated: !page,
      };
    }
    const batch = batchFor(action, movies, page.feed.revision, addDefaults);
    if (!batch) {
      return {
        ok: false,
        error: tr('Choose a root folder and quality profile before adding.'),
        invalidated: false,
      };
    }
    notice = failure = '';
    added = [];
    saving = true;
    const result = await applyDiscovery(batch);
    saving = false;
    if (!result.ok) {
      const invalidated = !result.status || result.status >= 500 || result.status === 409;
      failure = result.error + (invalidated ? ' Refresh discovery and check the library and exclusions before trying again.' : '');
      if (invalidated) {
        page = null;
        checked = [];
      }
      return { ok: false, error: failure, invalidated };
    }
    added = result.data.added;
    const count = action === 'add' ? added.length : result.data.excluded.length;
    const summary = `${count} ${count === 1 ? 'movie' : 'movies'}`;
    const searches = result.data.searches.length;
    notice = action === 'add'
      ? `Added ${summary} to the library.${searches ? ` Queued a search for ${searches === 1 ? 'it' : 'each of them'}.` : ''}`
      : `Excluded ${summary} from import lists.`;
    await load();
    return { ok: true };
  }
  async function apply(action: 'add' | 'exclude') {
    if (busy || !page || !selected.length) return;
    if (action === 'exclude' && !await confirmAction(`Exclude ${selected.length} selected movies from every movie import list?`)) return;
    await submitBatch(action, selected, defaults);
  }
  onMount(() => { void load(); void loadRoots(); void loadProfiles(); void loadTags(); });
  onDestroy(() => { stopped = true; });
</script>

<section aria-labelledby="discovery-heading">
  <h1 id="discovery-heading">{tr("Discover movies")}</h1>
  <p>{tr("Suggestions from the latest saved snapshots of enabled")} <a href={hashFor('import-lists')}>{tr("import lists")}</a>{tr(", plus trending, popular and recommended movies from the metadata service. Movies already in the library or excluded are hidden.")}</p>
  <div class="actions">
    {#if page}<p role="status">{freshnessLabel(page.feed, now)}</p>{/if}
    <button type="button" disabled={refreshing || refreshActive(page?.feed ?? null)} onclick={refreshFeed}>{tr("Refresh suggestions")}</button>
  </div>
  {#if refreshing}<p role="status">{tr("Fetching trending, popular and recommended movies…")}</p>{/if}
  {#if refreshError}<p role="alert">{refreshError}</p>{/if}
  <fieldset class="sources" disabled={busy}>
    <legend>{tr("Sources")}</legend>
    {#each SOURCES as source (source.key)}
      <label><input type="checkbox" checked={sources[source.key]} onchange={event => toggleSource(source.key, event.currentTarget.checked)} /> {source.label}</label>
    {/each}
    {#if noSource}<p role="alert">{tr("Choose at least one source.")}</p>{/if}
  </fieldset>
  <form onsubmit={event => { event.preventDefault(); term = search.trim(); void load(); }}>
    <label>{tr("Movie title")}<input type="search" maxlength="120" bind:value={search} disabled={busy} /></label>
    <label>{tr("Order by")}<select bind:value={sort} disabled={busy} onchange={() => { descending = undefined; queueMicrotask(() => load()); }}>
      {#each DISCOVERY_SORTS as option (option.value)}
        <option value={option.value}>{tr(option.label)}</option>
      {/each}
    </select></label>
    <button type="button" disabled={busy || noSource} aria-pressed={effectiveDescending} onclick={() => { descending = !effectiveDescending; void load(); }}>
      {tr("Descending")}
    </button>
    <div class="actions" role="group" aria-label={tr("Discovery view")}>
      <button type="button" aria-pressed={layout === 'table'} onclick={() => setLayout('table')}>{tr("Table")}</button>
      <button type="button" aria-pressed={layout === 'posters'} onclick={() => setLayout('posters')}>{tr("Posters")}</button>
      <button type="button" aria-pressed={layout === 'overview'} onclick={() => setLayout('overview')}>{tr("Overview")}</button>
    </div>
    <button disabled={busy || noSource}>{tr("Filter movies")}</button>
    <button type="button" disabled={busy || noSource} onclick={() => load()}>{tr("Refresh discovery")}</button>
  </form>

  <DiscoveryFiltersBar
    activeFilter={customFilter}
    disabled={busy || noSource}
    onapply={next => { customFilter = next; void load(); }}
  />

  {#if loading}<p role="status">{tr("Loading movie suggestions…")}</p>{/if}
  {#if saving}<p role="status">{tr("Saving selected movies…")}</p>{/if}
  {#if failure}<p role="alert">{failure}</p>{/if}
  {#if notice}
    <p role="status">{tr(notice)}</p>
    {#each added as id}<a href={libraryHash('movies', id)}>{tr("Open movie")} {id}</a>{' '}{/each}
  {/if}
  {#if page}
    {#if !page.total}
      <p>{term || hasDiscoveryFilter(customFilter) ? tr('No matching movies.') : tr('No new movies. Sync an enabled movie list with TMDB identifiers or refresh suggestions to find movies.')}</p>
    {:else}
      <div class="actions">
        <strong>{page.total} {tr("available ·")} {selected.length} selected</strong>
        <button disabled={busy} onclick={() => { checked = page?.items.slice(0, MAX_BATCH).map(m => m.tmdb_id) ?? []; }}>{tr("Select this page")}</button>
        <button disabled={busy || !checked.length} onclick={() => { checked = []; }}>{tr("Clear selection")}</button>
      </div>

      {#if layout === 'table'}
        <div class="table-scroll">
          <table aria-label={tr("Discovered movies")}>
            <thead>
              <tr>
                <th scope="col">{tr("Select")}</th>
                <th scope="col">{tr("Movie")}</th>
                <th scope="col">{tr("Rating")}</th>
                <th scope="col">{tr("Runtime")}</th>
                <th scope="col">{tr("In cinemas")}</th>
                <th scope="col">{tr("Sources")}</th>
                <th scope="col">{tr("Actions")}</th>
              </tr>
            </thead>
            <tbody>
              {#each page.items as movie (movie.tmdb_id)}
                {@const movieLabel = `${movie.title}${movie.year ? ` (${movie.year})` : ''}`}
                <tr>
                  <td>
                    <input type="checkbox" disabled={busy} value={movie.tmdb_id} bind:group={checked} aria-label={tr('Select {0}', { 0: movieLabel })} />
                  </td>
                  <td>
                    <div class="table-title">
                      <span class="poster"><ArtworkImage path={thumbnailPath(posterPath(movie.tmdb_id))} attempt={artworkAttempt} alt="" fallback="No poster" /></span>
                      <div>
                        <strong>{movieLabel}</strong>
                        <small class="meta-line">TMDB {movie.tmdb_id}{#if movie.status} · {tr(formatDiscoveryStatus(movie.status))}{/if}{#if movie.certification} · {movie.certification}{/if}</small>
                      </div>
                    </div>
                  </td>
                  <td>{formatDiscoveryRating(movie.rating)}</td>
                  <td>{movie.runtime ? `${movie.runtime} min` : '—'}</td>
                  <td>{formatDiscoveryDate(movie.in_cinemas)}</td>
                  <td>
                    {#each sourceBadges(movie) as badge}
                      <span class="badge">{badge}</span>{' '}
                    {/each}
                  </td>
                  <td>
                    <div class="row-actions">
                      <button type="button" disabled={busy} onclick={event => addModal?.open(movie, defaults, event.currentTarget)}>{tr('Add')} {movie.title}</button>
                      <button type="button" disabled={busy} onclick={event => excludeModal?.open(movie, event.currentTarget)}>{tr('Exclude')} {movie.title}</button>
                    </div>
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {:else if layout === 'posters'}
        <ul class="poster-grid" aria-label={tr("Discovered movies")}>
          {#each page.items as movie (movie.tmdb_id)}
            {@const movieLabel = `${movie.title}${movie.year ? ` (${movie.year})` : ''}`}
            <li class="poster-card">
              <div class="poster-head">
                <label class="poster-check">
                  <input type="checkbox" disabled={busy} value={movie.tmdb_id} bind:group={checked} />
                  <span>{movieLabel}</span>
                </label>
              </div>
              <span class="poster poster-lg"><ArtworkImage path={thumbnailPath(posterPath(movie.tmdb_id))} attempt={artworkAttempt} alt="" fallback="No poster" /></span>
              <div class="poster-meta">
                <small>TMDB {movie.tmdb_id}{#if movie.rating !== undefined && movie.rating !== null} · {formatDiscoveryRating(movie.rating)}{/if}{#if movie.runtime} · {movie.runtime} min{/if}</small>
                <div class="badge-list">
                  {#each sourceBadges(movie) as badge}<span class="badge">{badge}</span>{/each}
                </div>
              </div>
              <div class="row-actions">
                <button type="button" disabled={busy} onclick={event => addModal?.open(movie, defaults, event.currentTarget)}>{tr('Add')} {movie.title}</button>
                <button type="button" disabled={busy} onclick={event => excludeModal?.open(movie, event.currentTarget)}>{tr('Exclude')} {movie.title}</button>
              </div>
            </li>
          {/each}
        </ul>
      {:else}
        <ul class="overview-list" aria-label={tr("Discovered movies")}>
          {#each page.items as movie (movie.tmdb_id)}
            {@const movieLabel = `${movie.title}${movie.year ? ` (${movie.year})` : ''}`}
            <li class="overview-card">
              <input type="checkbox" disabled={busy} value={movie.tmdb_id} bind:group={checked} aria-label={tr('Select {0}', { 0: movieLabel })} />
              <span class="poster"><ArtworkImage path={thumbnailPath(posterPath(movie.tmdb_id))} attempt={artworkAttempt} alt="" fallback="No poster" /></span>
              <div class="card-body">
                <div class="card-head">
                  <strong>{movieLabel}</strong>
                  <div class="badge-list">
                    {#each sourceBadges(movie) as badge}<span class="badge">{badge}</span>{/each}
                  </div>
                </div>
                <small class="meta-line">
                  TMDB {movie.tmdb_id}
                  {#if movie.status} · {tr(formatDiscoveryStatus(movie.status))}{/if}
                  {#if movie.rating !== undefined && movie.rating !== null} · {tr('Rating')} {formatDiscoveryRating(movie.rating)}{/if}
                  {#if movie.runtime} · {movie.runtime} {tr('min')}{/if}
                  {#if movie.in_cinemas} · {tr('In cinemas')} {formatDiscoveryDate(movie.in_cinemas)}{/if}
                  {#if movie.certification} · {movie.certification}{/if}
                  {#if movie.studio} · {movie.studio}{/if}
                </small>
                {#if movie.overview}<p class="overview">{movie.overview}</p>{/if}
                {#if movie.genres?.length}<small class="meta-line">{movie.genres.join(', ')}</small>{/if}
                <div class="row-actions">
                  <button type="button" class="primary" disabled={busy} onclick={event => addModal?.open(movie, defaults, event.currentTarget)}>{tr('Add')} {movie.title}</button>
                  <button type="button" disabled={busy} onclick={event => excludeModal?.open(movie, event.currentTarget)}>{tr('Exclude')} {movie.title}</button>
                </div>
              </div>
            </li>
          {/each}
        </ul>
      {/if}

      {#if page.total > page.limit || page.offset > 0}
        <div class="actions">
          <button disabled={busy || !page.offset} onclick={() => load(Math.max(0, page!.offset - page!.limit))}>{tr("Previous suggestions")}</button>
          <button disabled={busy || page.offset + page.limit >= page.total} onclick={() => load(page!.offset + page!.limit)}>{tr("Next suggestions")}</button>
        </div>
      {/if}
      {#if selected.length}
        <fieldset disabled={busy}>
          <legend>{tr("Selected movies")}</legend>
          <div class="actions">
            <label>{tr("Movie root")}<select bind:value={root} disabled={readingRoots}>
              <option value={null}>{tr("Choose a root")}</option>
              {#each roots?.items ?? [] as item}<option value={item.id}>{item.path}</option>{/each}
            </select></label>
            {#if roots && roots.total > roots.limit}
              <button disabled={readingRoots || !roots.offset} onclick={() => loadRoots(roots!.offset - roots!.limit)}>{tr("Previous roots")}</button>
              <button disabled={readingRoots || roots.offset + roots.limit >= roots.total} onclick={() => loadRoots(roots!.offset + roots!.limit)}>{tr("Next roots")}</button>
            {/if}
            <label>{tr("Movie profile")}<select bind:value={profile} disabled={readingProfiles}>
              <option value={null}>{tr("Choose a profile")}</option>
              {#each profiles?.items ?? [] as item}<option value={item.id}>{item.name}</option>{/each}
            </select></label>
            {#if profiles && profiles.total > profiles.limit}
              <button disabled={readingProfiles || !profiles.offset} onclick={() => loadProfiles(profiles!.offset - profiles!.limit)}>{tr("Previous profiles")}</button>
              <button disabled={readingProfiles || profiles.offset + profiles.limit >= profiles.total} onclick={() => loadProfiles(profiles!.offset + profiles!.limit)}>{tr("Next profiles")}</button>
            {/if}
            <label>{tr("Minimum availability")}<select bind:value={availability}>
              {#each Object.entries(AVAILABILITY_LABELS) as [value, label]}<option {value}>{label}</option>{/each}
            </select></label>
            <label><input type="checkbox" bind:checked={monitored} /> {tr("Monitor movies")}</label>
            <label><input type="checkbox" bind:checked={searchOnAdd} disabled={!monitored} /> {tr("Search on add")}</label>
          </div>
          <fieldset class="tags">
            <legend>{tr("Tags")}</legend>
            {#each tags as tag (tag.id)}
              <label><input type="checkbox" value={tag.id} bind:group={tagIds} /> {tag.label}</label>
            {:else}<span>{tr("No movie tags exist.")}</span>{/each}
          </fieldset>
          {#if tagError}<p role="alert">{tagError}</p><button onclick={loadTags}>{tr("Retry tags")}</button>{/if}
          {#if rootError}<p role="alert">{rootError}</p><button onclick={() => loadRoots()}>{tr("Retry roots")}</button>
          {:else if roots && !roots.total}<p><a href={hashFor('media-management')}>{tr("Configure a movie root")}</a> {tr("before adding movies.")}</p>{/if}
          {#if profileError}<p role="alert">{profileError}</p><button onclick={() => loadProfiles()}>{tr("Retry profiles")}</button>
          {:else if profiles && !profiles.total}<p><a href={hashFor('profiles')}>{tr("Configure a movie profile")}</a> {tr("before adding movies.")}</p>{/if}
          <section aria-labelledby="discovery-defaults">
            <h2 id="discovery-defaults">{tr("Settings for")} {selected.length} {selected.length === 1 ? 'movie' : 'movies'}</h2>
            <dl>{#each preview as row}<dt>{row.label}</dt><dd>{row.value}</dd>{/each}</dl>
          </section>
          <p>{canSearch(defaults)
            ? 'Adding records the paths below, with the TMDb ID added if another title uses that folder. No folders are created. After each movie’s metadata refreshes, a background search starts for it.'
            : tr('Adding records the paths below, with the TMDb ID added if another title uses that folder. No folders are created and no search starts.')}</p>
          {#if directory}<ul>{#each selected as movie}<li>{directory.replace(/\/$/, '')}/{movie.folder}{movie.folder_final ? '' : ' (suggested by a list)'}</li>{/each}</ul>
            {#if selected.some(movie => !movie.folder_final)}<p>{tr("A folder suggested by a list can change: adding the movie looks up its title and year first.")}</p>{/if}{/if}
          <button disabled={!root || !profile || !directory} onclick={() => apply('add')}>{tr("Add selected movies")}</button>
          <button onclick={() => apply('exclude')}>{tr("Exclude selected movies")}</button>
        </fieldset>
      {/if}
    {/if}
  {/if}

  <DiscoveryAddModal
    bind:this={addModal}
    roots={roots?.items ?? []}
    rootsPage={roots}
    loadingRoots={readingRoots}
    onLoadRoots={loadRoots}
    profiles={profiles?.items ?? []}
    profilesPage={profiles}
    loadingProfiles={readingProfiles}
    onLoadProfiles={loadProfiles}
    {tags}
    {artworkAttempt}
    {saving}
    onconfirm={(movie, chosen) => submitBatch('add', [movie], chosen)}
    onrefresh={() => load()}
  />
  <DiscoveryExcludeModal
    bind:this={excludeModal}
    {artworkAttempt}
    {saving}
    onconfirm={movie => submitBatch('exclude', [movie], defaults)}
    onrefresh={() => load()}
  />
</section>

<style>
  section, fieldset { min-width: 0; overflow-wrap: anywhere; }
  form, .actions, .sources, .tags { display: flex; gap: 0.75rem; align-items: end; flex-wrap: wrap; max-width: none; }
  label { min-width: 0; }
  input, select { max-width: 100%; }
  input[type=checkbox] { width: 1.2rem; height: 1.2rem; }
  fieldset { margin-block: 1rem; border: 1px solid #a5b6c8; padding: 0.75rem; }
  .poster { display: block; inline-size: 46px; block-size: 69px; flex: none; border-radius: 3px; overflow: hidden; background: #e4ebf1; }
  .poster-lg { inline-size: 100%; block-size: auto; aspect-ratio: 2 / 3; }
  .badge-list { display: flex; flex-wrap: wrap; gap: 0.3rem; }
  .badge { display: inline-block; white-space: nowrap; font-size: 0.78rem; font-weight: 600; padding: 0.1rem 0.45rem; border-radius: 999px; background: #e0f2fe; color: #0c4a6e; border: 1px solid #7dd3fc; }
  .table-scroll { overflow-x: auto; margin-block: 0.75rem; }
  table { width: 100%; border-collapse: collapse; }
  th, td { text-align: start; padding: 0.45rem; border-bottom: 1px solid #d7e0e7; vertical-align: middle; }
  .table-title { display: flex; gap: 0.6rem; align-items: center; }
  .meta-line { display: block; color: var(--muted, #485f72); font-size: 0.85rem; }
  .row-actions { display: flex; flex-wrap: wrap; gap: 0.4rem; margin-top: 0.35rem; }
  .overview-list { padding: 0; list-style: none; display: grid; gap: 0.75rem; margin-block: 0.75rem; }
  .overview-card { display: grid; grid-template-columns: auto auto minmax(0, 1fr); gap: 0.75rem; align-items: start; padding: 0.75rem; border: 1px solid #cbd5de; border-radius: 6px; background: #fff; }
  .card-body { min-width: 0; display: grid; gap: 0.35rem; }
  .card-head { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; justify-content: space-between; }
  .overview { margin: 0; font-size: 0.9rem; }
  .poster-grid { padding: 0; list-style: none; display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 12.5rem), 1fr)); gap: 0.85rem; margin-block: 0.75rem; }
  .poster-card { display: grid; gap: 0.45rem; padding: 0.65rem; border: 1px solid #cbd5de; border-radius: 6px; background: #fff; align-content: start; }
  .poster-check { display: flex; align-items: center; gap: 0.45rem; font-weight: 650; }
  .poster-meta { display: grid; gap: 0.3rem; }
  dl { display: grid; grid-template-columns: max-content 1fr; gap: 0.25rem 1rem; }
  dt { font-weight: 600; }
  dd { margin: 0; }
  h2 { font-size: 1rem; }
  :global(html[data-theme='dark']) .overview-card,
  :global(html[data-theme='dark']) .poster-card { background: #192632; border-color: #495d6f; }
  :global(html[data-theme='dark']) .badge { background: #163649; color: #e0f4ff; border-color: #6bc4f0; }
</style>
