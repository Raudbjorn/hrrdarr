<script lang="ts">
  import { refreshOn } from './realtime';
  import { useTranslation } from './i18n';
  import { onEscape } from './confirmation';

  const tr = useTranslation();
  // Polling reads calendar data only. Release search always requires an explicit action.
  import { onMount, tick } from 'svelte';
  import type {
    CalendarPage,
    Episode,
    LibraryPreferences,
    MediaDomain,
    MovieCalendarEntry,
    MovieReleaseType,
    Tag,
    TvCalendarEntry,
  } from './api.generated';
  import { getEpisode, listCalendar, listTags } from './api';
  import ReleaseSearchPanel from './ReleaseSearchPanel.svelte';
  import EpisodeDialog from './EpisodeDialog.svelte';
  import CalendarFeeds from './CalendarFeeds.svelte';
  import CalendarOptionsModal from './CalendarOptionsModal.svelte';
  import CalendarLegend from './CalendarLegend.svelte';
  import CalendarEntryCard from './CalendarEntryCard.svelte';
  import {
    addDays,
    calendarClock,
    countLabel,
    dateLabel,
    defaultOptions,
    FEED_FUTURE_DAYS,
    FEED_PAST_DAYS,
    focusInRange,
    groupByDate,
    inRange,
    localDateOf,
    moveDate,
    movieItem,
    movieQuery,
    POLL_INTERVAL_MS,
    rangeFor,
    rangeTitle,
    readCalendarDefaults,
    RELEASE_LABELS,
    RELEASE_TYPES,
    step,
    tvItem,
    tvQuery,
    validateFeedWindow,
    weekday,
    WEEKDAYS,
    weeksOf,
    type CalendarItem,
    type CalendarOptions,
    type CalendarScope,
    type CalendarView,
    type LocalDate,
  } from './calendar-view';
  import {
    CALENDAR_DISPLAY_STORAGE_KEY,
    collapseDayItems,
    defaultCalendarDisplayOptions,
    readCalendarDisplayOptions,
    type CalendarDisplayOptions,
  } from './calendar-options';

  const { colorImpairedDomains = [], preferences, onsettings }: {
    colorImpairedDomains?: MediaDomain[];
    preferences: LibraryPreferences | null;
    onsettings: (domain: MediaDomain) => void;
  } = $props();

  const tvDisplay = $derived(preferences?.tv.display);
  const movieDisplay = $derived(preferences?.movies.display);
  const tvClock = $derived(tvDisplay && calendarClock(tvDisplay));
  const movieClock = $derived(movieDisplay && calendarClock(movieDisplay));
  const MONTH_CELL_ENTRIES = 4;
  const preferenceKey = 'hrrdarr.calendar.v1';
  const VIEW_CHOICES: readonly { id: CalendarView; label: string }[] = [
    { id: 'day', label: 'Day' },
    { id: 'week', label: 'Week' },
    { id: 'forecast', label: 'Forecast' },
    { id: 'month', label: 'Month' },
    { id: 'agenda', label: 'Agenda' },
  ];

  let preferenceError = $state('');
  let preferenceNotice = $state('');
  let displayOptions = $state<CalendarDisplayOptions>(defaultCalendarDisplayOptions());
  let optionsModalOpen = $state(false);
  let optionsOpener = $state<HTMLButtonElement>();

  let pastDaysInput = $state(String(FEED_PAST_DAYS));
  let futureDaysInput = $state(String(FEED_FUTURE_DAYS));

  function parseDayInput(raw: string | number | null | undefined): number {
    const trimmed = String(raw ?? '').trim();
    return /^\d+$/.test(trimmed) ? Number(trimmed) : Number.NaN;
  }

  const parsedPastDays = $derived(parseDayInput(pastDaysInput));
  const parsedFutureDays = $derived(parseDayInput(futureDaysInput));
  const feedWindowError = $derived(validateFeedWindow(parsedPastDays, parsedFutureDays));

  function restoreDefaults() {
    options = {
      ...defaultOptions(),
      unmonitored: tvDisplay?.unmonitored ?? false,
      moviesUnmonitored: movieDisplay?.unmonitored ?? false,
      specials: tvDisplay?.specials ?? true,
      premieresOnly: tvDisplay?.premieres_only ?? false,
      allDay: tvDisplay?.all_day ?? false,
      releaseTypes: movieDisplay?.release_types ?? [...RELEASE_TYPES],
    };
    try {
      const displayRaw = localStorage.getItem(CALENDAR_DISPLAY_STORAGE_KEY);
      if (displayRaw !== null) {
        const parsedDisplay = readCalendarDisplayOptions(displayRaw);
        if (parsedDisplay) displayOptions = parsedDisplay;
      }
      const raw = localStorage.getItem(preferenceKey);
      if (raw === null) return;
      const saved = readCalendarDefaults(raw);
      if (!saved) {
        preferenceError = 'Saved calendar options are invalid. Save new options or remove the saved ones.';
        return;
      }
      mode = saved.mode;
      scope = saved.scope;
      options = {
        ...options,
        unmonitored: saved.unmonitored,
        moviesUnmonitored: saved.moviesUnmonitored ?? saved.unmonitored,
        specials: saved.specials,
        releaseTypes: saved.releaseTypes,
        premieresOnly: saved.premieresOnly ?? false,
        allDay: saved.allDay ?? false,
        ...(saved.pastDays !== undefined ? { pastDays: saved.pastDays } : {}),
        ...(saved.futureDays !== undefined ? { futureDays: saved.futureDays } : {}),
      };
      if (saved.pastDays !== undefined) pastDaysInput = String(saved.pastDays);
      if (saved.futureDays !== undefined) futureDaysInput = String(saved.futureDays);
    } catch {
      preferenceError = 'Browser storage unavailable. Calendar defaults are in use.';
    }
  }

  function saveDisplayOptions(next: CalendarDisplayOptions) {
    displayOptions = next;
    preferenceNotice = '';
    preferenceError = '';
    try {
      localStorage.setItem(CALENDAR_DISPLAY_STORAGE_KEY, JSON.stringify(next));
    } catch {
      preferenceError = 'Could not persist calendar display options in this browser.';
    }
  }

  function saveDefaults(remove = false) {
    preferenceNotice = preferenceError = '';
    try {
      if (remove) {
        localStorage.removeItem(preferenceKey);
        localStorage.removeItem(CALENDAR_DISPLAY_STORAGE_KEY);
        displayOptions = defaultCalendarDisplayOptions();
      } else {
        const { specials, unmonitored, moviesUnmonitored, releaseTypes, premieresOnly, allDay } = options;
        const payload = {
          mode,
          scope,
          specials,
          unmonitored,
          moviesUnmonitored,
          releaseTypes,
          premieresOnly,
          allDay,
          ...(!feedWindowError ? { pastDays: parsedPastDays, futureDays: parsedFutureDays } : {}),
        };
        localStorage.setItem(preferenceKey, JSON.stringify(payload));
        localStorage.setItem(CALENDAR_DISPLAY_STORAGE_KEY, JSON.stringify(displayOptions));
      }
      preferenceNotice = remove
        ? 'Saved options removed. Defaults apply on your next visit.'
        : 'Calendar options saved in this browser.';
    } catch {
      preferenceError = 'Could not update calendar options in this browser.';
    }
  }

  const DOMAIN_NAMES: Record<MediaDomain, string> = { tv: 'TV', movies: 'Movies' };

  let scope = $state<CalendarScope>('both');
  let mode = $state<CalendarView>(window.matchMedia('(max-width: 650px)').matches ? 'agenda' : 'month');
  let today = $state<LocalDate>(localDateOf(new Date()));
  let anchor = $state<LocalDate>(localDateOf(new Date()));
  let focusDate = $state<LocalDate>(localDateOf(new Date()));
  let selectedDate = $state<LocalDate | null>(null);
  let options = $state<CalendarOptions>(defaultOptions());
  let tvPage = $state<CalendarPage<TvCalendarEntry> | null>(null);
  let moviePage = $state<CalendarPage<MovieCalendarEntry> | null>(null);
  let tvError = $state('');
  let movieError = $state('');
  let loading = $state(false);
  let loadedOnce = $state(false);
  let clockMs = $state(Date.now());
  let grid = $state<HTMLElement | null>(null);
  let readVersion = 0;
  let alive = true;
  let pageQuery = '';

  let episodeModal = $state<{ episode: Episode; series: string } | null>(null);
  let episodeLoading = $state(false);
  let episodeError = $state('');
  let episodeOpener: HTMLButtonElement | undefined;
  let episodeEpoch = 0;

  async function openEpisodeDialog(item: CalendarItem, button: HTMLButtonElement) {
    const epoch = ++episodeEpoch;
    episodeOpener = button;
    episodeLoading = true;
    episodeError = '';
    const result = await getEpisode(item.targetId);
    if (!alive || epoch !== episodeEpoch) return;
    episodeLoading = false;
    if (!result.ok) {
      episodeError = result.error;
      return;
    }
    episodeModal = { episode: result.data, series: item.title };
  }

  function cancelEpisodeDialog() {
    ++episodeEpoch;
    episodeLoading = false;
    episodeError = '';
    episodeModal = null;
  }

  function closeEpisodeDialog() {
    cancelEpisodeDialog();
    episodeOpener?.focus();
  }

  const clock = $derived(scope === 'movies' ? movieClock : tvClock);
  const relative = $derived((scope === 'movies' ? movieDisplay : tvDisplay)?.show_relative_dates);
  const range = $derived(rangeFor(mode, anchor, clock?.firstDay));
  const calendarDay = (at: Date) => clock?.civil(at) ?? localDateOf(at);
  const label = (date: LocalDate) => clock?.label(date, clockMs) ?? dateLabel(date);
  const title = $derived.by(() => {
    if (!clock) return rangeTitle(mode, anchor);
    if (mode === 'day') return label(anchor);
    if (mode === 'week') return `${label(range.first)} – ${label(weeksOf(range)[0][6])}`;
    if (mode === 'forecast') return `Forecast ${label(range.first)} – ${label(addDays(range.end, -1))}`;
    return clock.month(anchor);
  });
  const prevLabel = $derived(mode === 'day' ? 'Previous day' : mode === 'week' || mode === 'forecast' ? 'Previous week' : 'Previous month');
  const nextLabel = $derived(mode === 'day' ? 'Next day' : mode === 'week' || mode === 'forecast' ? 'Next week' : 'Next month');
  const showsTv = $derived(scope !== 'movies');
  const showsMovies = $derived(scope !== 'tv');
  const noReleaseTypes = $derived(showsMovies && options.releaseTypes.length === 0);
  const domains: MediaDomain[] = ['tv', 'movies'];

  let search = $state('');
  const term = $derived(search.trim().toLocaleLowerCase());
  let choices = $state<Record<MediaDomain, Tag[] | null>>({ tv: null, movies: null });
  let tagErrors = $state({ tv: '', movies: '' });
  let readingTags = $state({ tv: false, movies: false });

  async function readTags(domain: MediaDomain) {
    if (readingTags[domain]) return;
    readingTags[domain] = true;
    tagErrors[domain] = '';
    const result = await listTags(domain);
    if (!alive) return;
    readingTags[domain] = false;
    if (!result.ok) tagErrors[domain] = result.error;
    else if (!Array.isArray(result.data) || !result.data.every((tag) => tag?.media_type === domain && Number.isSafeInteger(tag.id) && tag.id > 0)) {
      tagErrors[domain] = 'Unexpected tag response.';
    } else {
      choices[domain] = result.data;
    }
  }

  function toggleTag(domain: MediaDomain, id: number, checked: boolean) {
    const tags = options.tags[domain];
    setOption({ tags: { ...options.tags, [domain]: checked ? [...tags, id] : tags.filter((tag) => tag !== id) } });
  }

  const items = $derived<CalendarItem[]>(
    [
      ...(showsTv && tvPage ? tvPage.items.map((entry) => tvItem(entry, clockMs, tvClock)) : []),
      ...(showsMovies && moviePage
        ? moviePage.items.map((entry) => movieItem(entry, movieClock?.civil(new Date(clockMs)) ?? localDateOf(new Date(clockMs))))
        : []),
    ].filter((item) => !term || (item.title + ' ' + item.detail).toLocaleLowerCase().includes(term)),
  );

  let searchKey = $state('');
  let panel = $state<HTMLElement>();
  let opener: HTMLButtonElement | undefined;
  const selectedSearch = $derived(items.find((item) => item.key === searchKey));

  async function openSearch(key: string, button: HTMLButtonElement) {
    opener = button;
    searchKey = key;
    await tick();
    panel?.focus();
  }

  const groups = $derived(groupByDate(items, range));
  const isGridMode = $derived(mode === 'month' || mode === 'week' || mode === 'forecast');
  const weeks = $derived(isGridMode ? weeksOf(range) : []);
  const visibleCount = $derived([...groups.values()].reduce((total, day) => total + day.length, 0));
  const errors = $derived(
    [
      showsTv && tvError ? `TV calendar could not be loaded: ${tvError}` : '',
      showsMovies && movieError ? `Movie calendar could not be loaded: ${movieError}` : '',
    ].filter(Boolean),
  );
  const notes = $derived.by(() => {
    const out: string[] = [];
    const tvD = showsTv ? tvPage?.diagnostics : undefined;
    const movieD = showsMovies ? moviePage?.diagnostics : undefined;
    if (tvD?.date_only_air_dates) {
      out.push(
        `${tvD.date_only_air_dates} ${tvD.date_only_air_dates === 1 ? 'episode has' : 'episodes have'} an air date in this range but no known air time, so ${tvD.date_only_air_dates === 1 ? 'it is' : 'they are'} not shown.`,
      );
    }
    const invalid = (tvD?.invalid_dates ?? 0) + (movieD?.invalid_dates ?? 0);
    if (invalid) {
      out.push(
        `${invalid} stored ${invalid === 1 ? 'date is' : 'dates are'} invalid and not shown; the calendar feed refuses to publish until ${invalid === 1 ? 'it is' : 'they are'} repaired.`,
      );
    }
    return out;
  });

  function columnHeaders() {
    if (mode === 'forecast' && weeks[0]) {
      return weeks[0].map((date) => {
        const dayName = WEEKDAYS[weekday(date)];
        return {
          key: date,
          abbr: dayName,
          text: clock ? clock.header(date) : `${dayName.slice(0, 3)} ${Number(date.slice(8))}`,
        };
      });
    }
    return (clock?.weekdays ?? WEEKDAYS).map((name, column) => ({
      key: name,
      abbr: name,
      text: mode === 'week' && clock && weeks[0] ? clock.header(weeks[0][column]) : name.slice(0, 3),
    }));
  }

  function queuedIdsFor(domain: MediaDomain): readonly number[] {
    return (domain === 'tv' ? tvPage?.queued_ids : moviePage?.queued_ids) ?? [];
  }
  function activeSearchIdsFor(domain: MediaDomain): readonly number[] {
    return (domain === 'tv' ? tvPage?.active_search_ids : moviePage?.active_search_ids) ?? [];
  }

  async function load() {
    const version = ++readVersion;
    const r = range;
    const opts = $state.snapshot(options);
    const wantTv = showsTv;
    const wantMovies = showsMovies;
    const mq = wantMovies ? movieQuery(r, opts) : null;
    const query = JSON.stringify([r, opts, wantTv, wantMovies]);
    if (query !== pageQuery) {
      tvPage = null;
      moviePage = null;
      tvError = '';
      movieError = '';
      pageQuery = query;
    }
    loading = true;
    const [tv, movies] = await Promise.all([
      wantTv ? listCalendar<TvCalendarEntry>('tv', tvQuery(r, opts, tvClock)) : Promise.resolve(null),
      mq ? listCalendar<MovieCalendarEntry>('movies', mq) : Promise.resolve(null),
    ]);
    if (!alive || version !== readVersion) return;
    loading = false;
    loadedOnce = true;
    clockMs = Date.now();
    today = calendarDay(new Date(clockMs));
    if (tv) {
      if (!tv.ok) { tvError = tv.error; tvPage = null; }
      else if (tv.data.media_type !== 'tv') { tvError = 'Unexpected calendar response.'; tvPage = null; }
      else { tvError = ''; tvPage = tv.data; }
    }
    if (wantMovies && !mq) { movieError = ''; moviePage = null; }
    if (movies) {
      if (!movies.ok) { movieError = movies.error; moviePage = null; }
      else if (movies.data.media_type !== 'movies') { movieError = 'Unexpected calendar response.'; moviePage = null; }
      else { movieError = ''; moviePage = movies.data; }
    }
  }

  function focusDay(date: LocalDate) {
    void tick().then(() => {
      const target = grid?.querySelector<HTMLButtonElement>(`button[data-date="${date}"]`)
        ?? document.querySelector<HTMLButtonElement>(`.day-view button[data-date="${date}"]`);
      target?.focus();
    });
  }

  function closeDay() {
    const date = selectedDate;
    if (!date || !isGridMode) return;
    cancelEpisodeDialog();
    selectedDate = null;
    focusDay(date);
  }

  function go(direction: -1 | 1) {
    cancelEpisodeDialog();
    anchor = step(mode, anchor, direction);
    focusDate = anchor;
    selectedDate = null;
    void load();
  }

  function goToday() {
    cancelEpisodeDialog();
    today = calendarDay(new Date());
    anchor = today;
    focusDate = today;
    selectedDate = null;
    void load();
  }

  function changeView(next: CalendarView) {
    if (next === mode) return;
    cancelEpisodeDialog();
    mode = next;
    alignFocus();
    void load();
  }

  function alignFocus() {
    focusDate = focusInRange(mode, anchor, focusDate, clock?.firstDay);
    if (selectedDate && !inRange(selectedDate, range)) selectedDate = null;
  }

  function changeScope(next: CalendarScope) {
    if (next === scope) return;
    cancelEpisodeDialog();
    const followingToday = anchor === today;
    scope = next;
    tvError = '';
    movieError = '';
    searchKey = '';
    if (followingToday) goToday();
    else { alignFocus(); void load(); }
  }

  function setOption(patch: Partial<CalendarOptions>) {
    cancelEpisodeDialog();
    options = { ...options, ...patch };
    void load();
  }

  function toggleRelease(type: MovieReleaseType, on: boolean) {
    setOption({ releaseTypes: RELEASE_TYPES.filter((t) => (t === type ? on : options.releaseTypes.includes(t))) });
  }

  function selectDay(date: LocalDate) {
    if (date !== selectedDate) cancelEpisodeDialog();
    selectedDate = date;
    focusDate = date;
  }

  function dayKey(event: KeyboardEvent, date: LocalDate) {
    if ((event.key === 'Enter' || event.key === ' ') && isGridMode) {
      event.preventDefault();
      selectDay(date);
      return;
    }
    const next = moveDate(date, event.key, clock?.firstDay);
    if (!next) return;
    event.preventDefault();
    focusDate = next;
    if (!inRange(next, range)) {
      cancelEpisodeDialog();
      anchor = next;
      void load();
    }
    focusDay(next);
  }

  onMount(() => {
    alive = true;
    restoreDefaults();
    goToday();
    const unsubscribe = refreshOn(['calendar', 'series', 'movie', 'episode', 'episodefile', 'moviefile'], () => { if (!loading) void load(); });
    const timer = setInterval(() => {
      if (!loading && document.visibilityState === 'visible') void load();
    }, POLL_INTERVAL_MS);
    return () => {
      alive = false;
      ++readVersion;
      ++episodeEpoch;
      unsubscribe(); clearInterval(timer);
    };
  });
</script>

<section class="calendar" aria-labelledby="calendar-heading" {@attach onEscape(closeDay)}>
  <h1 id="calendar-heading">{tr('Calendar')}</h1>
  {#if (showsTv && tvClock?.fallback) || (showsMovies && movieClock?.fallback)}
    <p role="alert">{tr('This browser does not recognize a saved time zone. Calendar uses UTC for that library. You can change the zone in UI settings.')}</p>
  {/if}
  <div class="toolbar">
    <div role="group" aria-label={tr('Calendar navigation')}>
      <button disabled={loading} onclick={() => go(-1)}>{tr(prevLabel)}</button>
      <button disabled={loading} onclick={goToday}>{tr('Today')}</button>
      <button disabled={loading} onclick={() => go(1)}>{tr(nextLabel)}</button>
    </div>
    <h2 id="calendar-range" aria-live="polite">{title}</h2>
    <nav aria-label={tr('Calendar view')}>
      {#each VIEW_CHOICES as choice (choice.id)}
        <button aria-pressed={mode === choice.id} onclick={() => changeView(choice.id)}>{tr(choice.label)}</button>
      {/each}
    </nav>
    <nav aria-label={tr('Calendar media')}>
      <button aria-pressed={scope === 'tv'} onclick={() => changeScope('tv')}>{tr('TV')}</button>
      <button aria-pressed={scope === 'movies'} onclick={() => changeScope('movies')}>{tr('Movies')}</button>
      <button aria-pressed={scope === 'both'} onclick={() => changeScope('both')}>{tr('Both')}</button>
    </nav>
    <button
      type="button"
      bind:this={optionsOpener}
      aria-haspopup="dialog"
      onclick={() => { optionsModalOpen = true; }}
    >{tr('Calendar options')}</button>
  </div>

  <form class="filters" aria-label={tr('Calendar filters')} onsubmit={(event) => event.preventDefault()}>
    <label class="calendar-search">{tr('Search visible titles')}<input type="search" maxlength="120" bind:value={search} /></label>
    <label class="check">
      <input
        type="checkbox"
        checked={scope === 'movies' ? options.moviesUnmonitored : options.unmonitored}
        indeterminate={scope === 'both' && options.unmonitored !== options.moviesUnmonitored}
        onchange={(e) => setOption({ ...(showsTv ? { unmonitored: e.currentTarget.checked } : {}), ...(showsMovies ? { moviesUnmonitored: e.currentTarget.checked } : {}) })}
      /> {tr('Include unmonitored')}
    </label>
    {#if showsTv}
      <label class="check"><input type="checkbox" checked={options.premieresOnly} onchange={(e) => setOption({ premieresOnly: e.currentTarget.checked })} /> {tr('Season premieres only')}</label>
      <label class="check"><input type="checkbox" checked={options.allDay} onchange={(e) => setOption({ allDay: e.currentTarget.checked })} /> {tr('All-day TV feed (UTC)')}</label>
      <label class="check"><input type="checkbox" checked={options.specials} onchange={(e) => setOption({ specials: e.currentTarget.checked })} /> {tr('Include specials')}</label>
    {/if}
    {#if showsMovies}
      <fieldset>
        <legend>{tr('Movie release types')}</legend>
        {#each RELEASE_TYPES as type (type)}
          <label class="check">
            <input type="checkbox" checked={options.releaseTypes.includes(type)} onchange={(e) => toggleRelease(type, e.currentTarget.checked)} />
            <span class={`swatch type-${type}`} aria-hidden="true"></span>{tr(RELEASE_LABELS[type])}
          </label>
        {/each}
      </fieldset>
    {/if}
    {#each domains as domain}
      {#if scope === 'both' || scope === domain}
        <details ontoggle={(e) => { if (e.currentTarget.open && !choices[domain]) void readTags(domain); }}>
          <summary>{DOMAIN_NAMES[domain]} {tr('tags (')}{options.tags[domain].length || 'all'})</summary>
          {#if readingTags[domain]}<p role="status">{tr('Loading tags…')}</p>
          {:else if tagErrors[domain]}<p role="alert">{tagErrors[domain]}</p><button type="button" onclick={() => readTags(domain)}>{tr('Retry tags')}</button>
          {:else if choices[domain]?.length}
            <fieldset>
              <legend>{tr('Match any')} {DOMAIN_NAMES[domain]} {tr('tag (up to 64)')}</legend>
              {#each choices[domain] ?? [] as tag (tag.id)}
                {@const checked = options.tags[domain].includes(tag.id)}
                <label class="check"><input type="checkbox" {checked} disabled={!checked && options.tags[domain].length >= 64} onchange={(e) => toggleTag(domain, tag.id, e.currentTarget.checked)} />{tag.label}</label>
              {/each}
            </fieldset>
          {:else}<p>{tr('No tags configured.')}</p>{/if}
        </details>
      {/if}
    {/each}
    <button type="button" disabled={loading} onclick={() => load()}>{tr('Refresh calendar')}</button>
  </form>

  <details class="preferences">
    <summary>{tr('Calendar preferences')}</summary>
    <p>{tr('Remember the view, media, monitoring, specials, premieres, TV feed, display options and release types in this browser. Dates, title searches and tags reset on the next visit.')}</p>
    <div class="actions">
      <button aria-keyshortcuts="Control+s Meta+s" onclick={() => saveDefaults()}>{tr('Save calendar options')}</button>
      <button onclick={() => saveDefaults(true)}>{tr('Remove saved options')}</button>
    </div>
    {#if preferenceNotice}<p role="status">{preferenceNotice}</p>{/if}
  </details>
  {#if preferenceError}<p role="alert">{preferenceError}</p>{/if}

  <CalendarLegend
    tvZone={tvDisplay && tvDisplay.time_zone !== 'local' ? tvDisplay.time_zone : 'local air time'}
    fullColor={displayOptions.fullColorEvents}
    enhanced={colorImpairedDomains.length > 0}
  />

  {#if selectedSearch}
    <section aria-labelledby="calendar-search-heading" tabindex="-1" bind:this={panel}>
      <h2 id="calendar-search-heading">{selectedSearch.title} · {selectedSearch.detail}</h2>
      <button onclick={() => { searchKey = ''; opener?.focus(); }}>{tr('Close release search')}</button>
      {#key selectedSearch.key}
        <ReleaseSearchPanel
          target={{ media_type: selectedSearch.domain === 'tv' ? 'episode' : 'movie', id: selectedSearch.targetId }}
          label={selectedSearch.domain === 'tv' ? `${selectedSearch.title} · ${selectedSearch.detail}` : selectedSearch.title}
          initialSearch="interactive"
          {onsettings}
        />
      {/key}
    </section>
  {/if}
  {#if episodeLoading}<p role="status">{tr('Loading episode details…')}</p>{/if}
  {#if episodeError}<p role="alert" class="error">{episodeError}</p>{/if}
  {#if loading}<p role="status">{tr('Loading calendar…')}</p>{/if}
  {#each errors as message (message)}<p role="alert" class="error">{message}</p>{/each}
  {#if errors.length}<button disabled={loading} onclick={() => load()}>{tr('Retry loading calendar')}</button>{/if}
  {#if noReleaseTypes}<p role="note">{tr('Choose at least one movie release type to show movies.')}</p>{/if}
  {#each notes as note (note)}<p role="note">{note}</p>{/each}
  {#if loadedOnce && !loading && !errors.length && visibleCount === 0}
    <p class="empty" role="status">{tr('Nothing scheduled in')} {title} {tr('for these filters.')}</p>
  {/if}

  {#if mode === 'agenda'}
    <section class="agenda" aria-label={tr('Agenda')} aria-busy={loading}>
      {#each [...groups.entries()] as [date, dayItems] (date)}
        {@const entries = collapseDayItems(dayItems, displayOptions.collapseMultipleEpisodes)}
        <section aria-labelledby={`agenda-${date}`}>
          <h3 id={`agenda-${date}`}>{label(date)}{date === today && !relative ? ' (today)' : ''}</h3>
          <ul aria-label={tr('Entries for {date}', { date: label(date) })}>
            {#each entries as entry (entry.key)}
              <CalendarEntryCard
                {entry}
                compact={false}
                link={true}
                {displayOptions}
                {colorImpairedDomains}
                queuedIds={entry.kind === 'single' ? queuedIdsFor(entry.item.domain) : queuedIdsFor('tv')}
                activeSearchIds={entry.kind === 'single' ? activeSearchIdsFor(entry.item.domain) : activeSearchIdsFor('tv')}
                onsearch={openSearch}
                onepisode={openEpisodeDialog}
              />
            {/each}
          </ul>
        </section>
      {/each}
    </section>
  {:else if mode === 'day'}
    {@const dayItems = groups.get(anchor) ?? []}
    {@const entries = collapseDayItems(dayItems, displayOptions.collapseMultipleEpisodes)}
    <section class="day-view" aria-label={tr('Day view')} aria-busy={loading}>
      <div class="day-view-header">
        <button
          class="day day-heading-btn"
          type="button"
          data-date={anchor}
          aria-current={anchor === today ? 'date' : undefined}
          aria-label={`${label(anchor)}${anchor === today && !relative ? ' (today)' : ''}: ${countLabel(dayItems.length)}`}
          onkeydown={(event) => dayKey(event, anchor)}
        >{label(anchor)}{anchor === today && !relative ? ' (today)' : ''}</button>
        <span class="muted">{countLabel(dayItems.length)}</span>
      </div>
      {#if entries.length}
        <ul aria-label={tr('Entries for {date}', { date: label(anchor) })}>
          {#each entries as entry (entry.key)}
            <CalendarEntryCard
              {entry}
              compact={false}
              link={true}
              {displayOptions}
              {colorImpairedDomains}
              queuedIds={entry.kind === 'single' ? queuedIdsFor(entry.item.domain) : queuedIdsFor('tv')}
              activeSearchIds={entry.kind === 'single' ? activeSearchIdsFor(entry.item.domain) : activeSearchIdsFor('tv')}
              onsearch={openSearch}
              onepisode={openEpisodeDialog}
            />
          {/each}
        </ul>
      {/if}
      <p class="muted">{tr('Use Left/Right arrow keys on the date header to move day by day, or Page Up/Down for months.')}</p>
    </section>
  {:else}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (The scroll region needs keyboard access independently of the grid's day navigation.) -->
    <div class="grid-scroll" role="region" aria-label={tr('Calendar grid')} tabindex="0">
      <table role="grid" aria-labelledby="calendar-range" aria-describedby="calendar-keys" aria-busy={loading} bind:this={grid}>
        <thead>
          <tr>
            {#each columnHeaders() as col (col.key)}
              <th scope="col" abbr={col.abbr}>{col.text}</th>
            {/each}
          </tr>
        </thead>
        <tbody>
          {#each weeks as week (week[0])}
            <tr>
              {#each week as date (date)}
                {@const dayItems = groups.get(date) ?? []}
                {@const entries = collapseDayItems(dayItems, displayOptions.collapseMultipleEpisodes)}
                <td
                  role="gridcell"
                  aria-selected={selectedDate === date}
                  class:outside={mode === 'month' && date.slice(0, 7) !== anchor.slice(0, 7)}
                  class:today={date === today}
                >
                  <button
                    class="day"
                    type="button"
                    data-date={date}
                    tabindex={date === focusDate ? 0 : -1}
                    aria-current={date === today ? 'date' : undefined}
                    aria-label={`${label(date)}${date === today && !relative ? ' (today)' : ''}: ${countLabel(dayItems.length)}`}
                    onclick={() => selectDay(date)}
                    onkeydown={(event) => dayKey(event, date)}
                    onfocus={() => { focusDate = date; }}
                  >{Number(date.slice(8))}{#if dayItems.length}<span class="day-count" aria-hidden="true">{dayItems.length}</span>{/if}</button>
                  {#if entries.length}
                    <ul>
                      {#each (mode === 'month' ? entries.slice(0, MONTH_CELL_ENTRIES) : entries) as entry (entry.key)}
                        <CalendarEntryCard
                          {entry}
                          compact={mode === 'month'}
                          link={false}
                          {displayOptions}
                          {colorImpairedDomains}
                          queuedIds={entry.kind === 'single' ? queuedIdsFor(entry.item.domain) : queuedIdsFor('tv')}
                          activeSearchIds={entry.kind === 'single' ? activeSearchIdsFor(entry.item.domain) : activeSearchIdsFor('tv')}
                          onsearch={openSearch}
                          onepisode={openEpisodeDialog}
                        />
                      {/each}
                    </ul>
                    {#if mode === 'month' && entries.length > MONTH_CELL_ENTRIES}
                      <p class="more">+{entries.length - MONTH_CELL_ENTRIES} {tr('more')}</p>
                    {/if}
                  {/if}
                </td>
              {/each}
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    <p id="calendar-keys" class="muted">{tr("Use the arrow keys to move between days, Home/End for the week, Page Up/Down for months, Enter to show a day's details, and Escape to close them.")}</p>
  {/if}

  {#if selectedDate && isGridMode}
    {@const dayItems = groups.get(selectedDate) ?? []}
    {@const entries = collapseDayItems(dayItems, displayOptions.collapseMultipleEpisodes)}
    <section class="details" aria-labelledby="calendar-day-heading">
      <h2 id="calendar-day-heading">{label(selectedDate)}</h2>
      {#if entries.length}
        <ul aria-label={tr('Entries for {date}', { date: label(selectedDate) })}>
          {#each entries as entry (entry.key)}
            <CalendarEntryCard
              {entry}
              compact={false}
              link={true}
              {displayOptions}
              {colorImpairedDomains}
              queuedIds={entry.kind === 'single' ? queuedIdsFor(entry.item.domain) : queuedIdsFor('tv')}
              activeSearchIds={entry.kind === 'single' ? activeSearchIdsFor(entry.item.domain) : activeSearchIdsFor('tv')}
              onsearch={openSearch}
              onepisode={openEpisodeDialog}
            />
          {/each}
        </ul>
      {:else}
        <p>{tr('Nothing scheduled on this day.')}</p>
      {/if}
      <button type="button" onclick={closeDay}>{tr('Close day details')}</button>
    </section>
  {/if}

  <CalendarFeeds
    {showsTv}
    {showsMovies}
    {options}
    bind:pastDaysInput
    bind:futureDaysInput
  />

  {#if optionsModalOpen}
    <CalendarOptionsModal
      options={displayOptions}
      onsave={saveDisplayOptions}
      onclose={() => { optionsModalOpen = false; optionsOpener?.focus(); }}
    />
  {/if}

  {#if episodeModal}
    <EpisodeDialog
      episode={episodeModal.episode}
      series={episodeModal.series}
      onclose={closeEpisodeDialog}
      {onsettings}
    />
  {/if}
</section>

<style>
  .calendar { min-width: 0; background: #fff; border: 1px solid #cbd5de; padding: 1.5rem; }
  .toolbar { display: flex; flex-wrap: wrap; gap: 1rem; align-items: center; justify-content: space-between; }
  .toolbar nav, .toolbar [role="group"] { display: flex; flex-wrap: wrap; gap: .5rem; }
  .toolbar h2 { margin: 0; font-size: 1.25rem; }
  .filters { display: flex; flex-wrap: wrap; gap: .8rem; align-items: end; max-width: none; margin: 1rem 0; }
  .calendar-search, .filters details { grid-column: 1 / -1; min-width: 0; max-width: 100%; overflow-wrap: anywhere; }
  .filters summary { cursor: pointer; padding-block: .6rem; }
  .filters fieldset { display: flex; flex-wrap: wrap; gap: 0 .8rem; min-width: 0; margin: 0; border: 1px solid #dce3e9; padding: 0 .7rem; }
  .check { display: inline-flex; align-items: center; gap: .35rem; min-height: 2.75rem; font-weight: 600; cursor: pointer; }
  .check input { flex: none; width: 1.15rem; height: 1.15rem; margin: 0; padding: 0; }
  .swatch { display: inline-block; flex: none; width: .9rem; height: .9rem; border-left: 4px solid #1d5ba8; background: #e8f1fb; }
  .swatch.type-in_cinemas { border-color: #7c2da8; background: #f4eafa; }
  .swatch.type-digital { border-color: #166b5c; background: #e6f5f2; }
  .swatch.type-physical { border-color: #9a5200; background: #fbefe0; }
  .preferences summary { padding: .6rem 0; cursor: pointer; }
  .day-count { display: none; }
  .day-view { margin-top: .75rem; }
  .day-view-header { display: flex; flex-wrap: wrap; align-items: center; gap: .75rem; margin-bottom: .5rem; }
  .day-heading-btn { font-size: 1.05rem; padding: .35rem .7rem; }
  .grid-scroll { position: relative; overflow-x: auto; container-type: inline-size; }
  table { border-collapse: collapse; width: 100%; table-layout: fixed; min-width: 640px; }
  th { font-size: .85rem; padding: .3rem; border-bottom: 1px solid #cbd5de; }
  td { vertical-align: top; border: 1px solid #dce3e9; padding: .25rem; height: 6.5rem; }
  td.outside { background: #f6f8fa; color: #5b6773; }
  td.today { box-shadow: inset 0 0 0 2px #245ba8; }
  td[aria-selected="true"] { background: #eef4fc; }
  .day { min-width: 2rem; padding: .1rem .4rem; font-weight: 600; }
  .day:focus-visible { outline-offset: 1px; }
  td ul, .agenda ul, .details ul, .day-view ul { list-style: none; padding: 0; margin: .25rem 0 0; }
  .agenda h3 { font-size: 1rem; margin: 1rem 0 .25rem; }
  .more { font-size: .75rem; margin: .1rem 0; }
  .details { border-top: 2px solid #245ba8; margin-top: 1.5rem; padding-top: 1rem; }
  .empty { font-style: italic; }
  @media (max-width: 800px) { .calendar { padding: 1rem; } td { height: auto; } }
  @media (max-width: 650px) {
    .toolbar { display: grid; grid-template-columns: minmax(0, 1fr); gap: .6rem; }
    .toolbar button { flex: 1 1 auto; padding-inline: .35rem; }
    button { min-height: 2.75rem; }
    .day { min-width: 2.75rem; }
    .filters { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: .5rem; }
    .filters fieldset, .filters button { grid-column: 1 / -1; justify-self: stretch; }
  }
  @container (max-width: 640px) {
    table { min-width: 0; }
    td, th { height: auto; padding: .08rem; text-align: center; }
    th { font-size: .8rem; }
    td ul, td .more { display: none; }
    .day { width: 100%; min-width: 0; min-height: 2.75rem; padding: .1rem; }
    .day-count { display: block; color: #174e85; font-size: .78rem; background: #d9eafb; border-radius: .25rem; }
  }
</style>
