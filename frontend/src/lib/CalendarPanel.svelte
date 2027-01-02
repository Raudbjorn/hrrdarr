<script lang="ts">
  import { useTranslation } from './i18n';
  import { onEscape } from './confirmation';

  const tr = useTranslation();
  // Polling reads calendar data only. Release search always requires an explicit action.
  import { onMount, tick } from 'svelte';
  import type { LibraryPreferences, Tag, CalendarPage, MediaDomain, MovieCalendarEntry, MovieReleaseType, TvCalendarEntry } from './api.generated';
  import { downloadFile, installedFiles, listCalendar, listTags } from './api';
  import ReleaseSearchPanel from './ReleaseSearchPanel.svelte';
  import CalendarSubscribe from './CalendarSubscribe.svelte';
  import { hashFor, libraryHash } from './routes';
  import {
    calendarClock, POLL_INTERVAL_MS, RELEASE_LABELS, RELEASE_TYPES, STATUS_LABELS, WEEKDAYS, countLabel, dateLabel, defaultOptions, readCalendarDefaults, feedPath, focusInRange,
    groupByDate, inRange, localDateOf, moveDate, movieItem, movieQuery, rangeFor, rangeTitle, step, tvItem, tvQuery, webcalUrl, weeksOf,
    type CalendarItem, type CalendarOptions, type CalendarScope, type CalendarStatus, type CalendarView, type LocalDate,
  } from './calendar-view';

  const { colorImpairedDomains = [], preferences, onsettings }: {
    colorImpairedDomains?: MediaDomain[]; preferences: LibraryPreferences | null; onsettings: (domain:MediaDomain)=>void;
  } = $props();
  const tvDisplay = $derived(preferences?.tv.display);
  const movieDisplay = $derived(preferences?.movies.display);
  const tvClock = $derived(tvDisplay && calendarClock(tvDisplay));
  const movieClock = $derived(movieDisplay && calendarClock(movieDisplay));
  const MONTH_CELL_ENTRIES = 4;
  const preferenceKey = 'hrrdarr.calendar.v1';
  let preferenceError = $state(''), preferenceNotice = $state('');
  function restoreDefaults() {
    options = {...defaultOptions(), unmonitored: tvDisplay?.unmonitored ?? false,
      moviesUnmonitored: movieDisplay?.unmonitored ?? false, specials: tvDisplay?.specials ?? true,
      premieresOnly: tvDisplay?.premieres_only ?? false, allDay: tvDisplay?.all_day ?? false,
      releaseTypes: movieDisplay?.release_types ?? [...RELEASE_TYPES]};
    try {
      const raw = localStorage.getItem(preferenceKey);
      if (raw === null) return;
      const saved = readCalendarDefaults(raw);
      if (!saved) {
        preferenceError = 'Saved calendar options are invalid. Save new options or remove the saved ones.';
        return;
      }
      mode = saved.mode;
      scope = saved.scope;
      options = {...options, unmonitored:saved.unmonitored, moviesUnmonitored:saved.moviesUnmonitored ?? saved.unmonitored,
        specials:saved.specials, releaseTypes:saved.releaseTypes, premieresOnly:saved.premieresOnly ?? false, allDay:saved.allDay ?? false};
    } catch {preferenceError = 'Browser storage unavailable. Calendar defaults are in use.';}
  }
  function saveDefaults(remove=false) {
    preferenceNotice = preferenceError = '';
    try {
      if (remove) localStorage.removeItem(preferenceKey);
      else {
        const {specials,unmonitored,moviesUnmonitored,releaseTypes,premieresOnly,allDay} = options;
        localStorage.setItem(preferenceKey,JSON.stringify({mode,scope,specials,unmonitored,moviesUnmonitored,releaseTypes,premieresOnly,allDay}));
      }
      preferenceNotice = remove ? 'Saved options removed. Defaults apply on your next visit.' : 'Calendar options saved in this browser.';
    } catch {preferenceError = 'Could not update calendar options in this browser.';}
  }
  const DOMAIN_NAMES: Record<MediaDomain, string> = { tv: 'TV', movies: 'Movies' };

  let scope = $state<CalendarScope>('both');
  let mode = $state<CalendarView>(window.matchMedia('(max-width: 650px)').matches ? 'agenda' : 'month');
  let today = $state<LocalDate>(localDateOf(new Date()));
  let anchor = $state<LocalDate>(localDateOf(new Date()));
  let focusDate = $state<LocalDate>(localDateOf(new Date()));
  let selectedDate = $state<LocalDate | null>(null);
  let options = $state<CalendarOptions>(defaultOptions());
  let tvPage = $state<CalendarPage<TvCalendarEntry> | null>(null), moviePage = $state<CalendarPage<MovieCalendarEntry> | null>(null);
  let tvError = $state(''), movieError = $state(''), loading = $state(false), loadedOnce = $state(false);
  let clockMs = $state(Date.now());
  let downloading = $state(false);
  async function exportCalendar(path: string, domain: MediaDomain) {
    if (downloading) return;
    downloading = true;
    copyError = '';
    if (!await downloadFile(path, domain + '.ics')) copyError = 'Calendar download failed. Check your session and calendar dates.';
    downloading = false;
  }
  let copyNotice = $state(''), copyError = $state('');
  let grid = $state<HTMLElement | null>(null);
  let readVersion = 0, alive = true, pageQuery = '';

  const clock = $derived(scope==='movies' ? movieClock : tvClock);
  const relative = $derived((scope==='movies' ? movieDisplay : tvDisplay)?.show_relative_dates);
  const range = $derived(rangeFor(mode, anchor, clock?.firstDay));
  const calendarDay = (at:Date) => clock?.civil(at) ?? localDateOf(at);
  const label = (date:LocalDate) => clock?.label(date, clockMs) ?? dateLabel(date);
  const title = $derived(!clock ? rangeTitle(mode, anchor) : mode==='week' ?
    label(range.first)+' – '+label(weeksOf(range)[0][6]) : clock.month(anchor));
  const unit = $derived(mode === 'week' ? 'week' : 'month');
  const showsTv = $derived(scope !== 'movies'), showsMovies = $derived(scope !== 'tv');
  const noReleaseTypes = $derived(showsMovies && options.releaseTypes.length === 0);
  const domains: MediaDomain[] = ['tv','movies'];
  let search = $state('');
  const term = $derived(search.trim().toLocaleLowerCase());
  let choices = $state<Record<MediaDomain, Tag[] | null>>({tv:null,movies:null});
  let tagErrors = $state({tv:'',movies:''}), readingTags = $state({tv:false,movies:false});
  async function readTags(domain:MediaDomain) {
    if (readingTags[domain]) return;
    readingTags[domain] = true;
    tagErrors[domain] = '';
    const result = await listTags(domain);
    if (!alive) return;
    readingTags[domain] = false;
    if (!result.ok) tagErrors[domain] = result.error;
    else if (!Array.isArray(result.data) || !result.data.every(tag => tag?.media_type === domain && Number.isSafeInteger(tag.id) && tag.id > 0))
      tagErrors[domain] = 'Unexpected tag response.';
    else choices[domain] = result.data;
  }
  function toggleTag(domain:MediaDomain, id:number, checked:boolean) {
    const tags = options.tags[domain];
    setOption({tags:{...options.tags,[domain]:checked ? [...tags,id] : tags.filter(tag => tag !== id)}});
  }
  const items = $derived<CalendarItem[]>([
    ...(showsTv && tvPage ? tvPage.items.map((entry) => tvItem(entry, clockMs, tvClock)) : []),
    ...(showsMovies && moviePage ? moviePage.items.map((entry) => movieItem(entry, movieClock?.civil(new Date(clockMs)) ?? localDateOf(new Date(clockMs)))) : []),
  ].filter(item => !term || (item.title + ' ' + item.detail).toLocaleLowerCase().includes(term)));
  let searchKey = $state('');
  let panel = $state<HTMLElement>(), opener: HTMLButtonElement | undefined;
  const selectedSearch = $derived(items.find(item => item.key === searchKey));
  async function openSearch(key:string, button: HTMLButtonElement) {
    opener = button; searchKey = key;
    await tick(); panel?.focus();
  }
  const groups = $derived(groupByDate(items, range));
  const weeks = $derived(mode === 'agenda' ? [] : weeksOf(range));
  const visibleCount = $derived([...groups.values()].reduce((total, day) => total + day.length, 0));
  const errors = $derived([showsTv && tvError ? `TV calendar could not be loaded: ${tvError}` : '', showsMovies && movieError ? `Movie calendar could not be loaded: ${movieError}` : ''].filter(Boolean));
  const notes = $derived.by(() => {
    const out: string[] = [];
    const tvD = showsTv ? tvPage?.diagnostics : undefined, movieD = showsMovies ? moviePage?.diagnostics : undefined;
    if (tvD?.date_only_air_dates) out.push(`${tvD.date_only_air_dates} ${tvD.date_only_air_dates === 1 ? 'episode has' : 'episodes have'} an air date in this range but no known air time, so ${tvD.date_only_air_dates === 1 ? 'it is' : 'they are'} not shown.`);
    const invalid = (tvD?.invalid_dates ?? 0) + (movieD?.invalid_dates ?? 0);
    if (invalid) out.push(`${invalid} stored ${invalid === 1 ? 'date is' : 'dates are'} invalid and not shown; the calendar feed refuses to publish until ${invalid === 1 ? 'it is' : 'they are'} repaired.`);
    return out;
  });
  const feeds = $derived((['tv', 'movies'] as MediaDomain[]).filter((d) => d === 'tv' ? showsTv : showsMovies).map((domain) => {
    const path = feedPath(domain, options);
    const url = path && typeof location !== 'undefined' ? `${location.origin}${path}` : null;
    return { domain, path, url, webcal: url ? webcalUrl(url) : null };
  }));

  async function load() {
    const version = ++readVersion, r = range, opts = $state.snapshot(options), wantTv = showsTv, wantMovies = showsMovies;
    const mq = wantMovies ? movieQuery(r, opts) : null;
    const query = JSON.stringify([r, opts, wantTv, wantMovies]);
    if (query !== pageQuery) {
      tvPage = null; moviePage = null; tvError = ''; movieError = ''; pageQuery = query;
    }
    loading = true;
    const [tv, movies] = await Promise.all([
      wantTv ? listCalendar<TvCalendarEntry>('tv', tvQuery(r, opts, tvClock)) : Promise.resolve(null),
      mq ? listCalendar<MovieCalendarEntry>('movies', mq) : Promise.resolve(null),
    ]);
    if (!alive || version !== readVersion) return;
    loading = false; loadedOnce = true; clockMs = Date.now(); today = calendarDay(new Date(clockMs));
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
    void tick().then(() => grid?.querySelector<HTMLButtonElement>(`button[data-date="${date}"]`)?.focus());
  }
  function closeDay() {
    const date = selectedDate;
    if (!date || mode === 'agenda') return;
    selectedDate = null; focusDay(date);
  }
  function go(direction: -1 | 1) {
    anchor = step(mode, anchor, direction); focusDate = anchor; selectedDate = null; void load();
  }
  function goToday() {
    today = calendarDay(new Date()); anchor = today; focusDate = today; selectedDate = null; void load();
  }
  function changeView(next: CalendarView) {
    if (next === mode) return;
    mode = next;
    // The roving tabindex needs the focused day inside the rendered range: a day reached by
    // arrowing in another view can sit outside the week or month the new view renders, which
    // would leave the grid without a tabbable day.
    alignFocus();
    void load();
  }
  function alignFocus() {
    focusDate = focusInRange(mode, anchor, focusDate, clock?.firstDay);
    if (selectedDate && !inRange(selectedDate, range)) selectedDate = null;
  }
  function changeScope(next: CalendarScope) {
    if (next === scope) return;
    const followingToday = anchor === today;
    scope = next; tvError = ''; movieError = ''; searchKey = '';
    if (followingToday) goToday();
    else { alignFocus(); void load(); }
  }
  function setOption(patch: Partial<CalendarOptions>) {
    options = { ...options, ...patch }; void load();
  }
  function toggleRelease(type: MovieReleaseType, on: boolean) {
    setOption({ releaseTypes: RELEASE_TYPES.filter((t) => t === type ? on : options.releaseTypes.includes(t)) });
  }
  function selectDay(date: LocalDate) {
    selectedDate = date; focusDate = date;
  }
  function dayKey(event: KeyboardEvent, date: LocalDate) {
    if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); selectDay(date); return; }
    const next = moveDate(date, event.key, clock?.firstDay);
    if (!next) return;
    event.preventDefault();
    focusDate = next;
    if (!inRange(next, range)) { anchor = next; void load(); }
    focusDay(next);
  }
  async function copy(url: string, domain: MediaDomain) {
    copyNotice = ''; copyError = '';
    try { await navigator.clipboard.writeText(url); copyNotice = `${DOMAIN_NAMES[domain]} feed link copied.`; }
    catch { copyError = 'Copying is not available here; select the link text and copy it manually.'; }
  }
  const statusMark: Record<CalendarStatus, string> = { downloaded: '✓', missing: '!', airing: '●', unaired: '○', upcoming: '○', unmonitored: '–' };

  onMount(() => {
    alive = true; restoreDefaults(); goToday();
    const timer = setInterval(() => { if (!loading && document.visibilityState === 'visible') void load(); }, POLL_INTERVAL_MS);
    return () => { alive = false; ++readVersion; clearInterval(timer); };
  });
</script>

{#snippet entry(item: CalendarItem, compact: boolean, link=false)}
  {@const activity = item.domain === 'tv' ? tvPage : moviePage}
  {@const queued = activity?.queued_ids?.includes(item.targetId)}
  {@const searching = activity?.active_search_ids?.includes(item.targetId)}
  <li class:enhanced={colorImpairedDomains.includes(item.domain)} class={`entry ${item.domain} ${item.releaseType ? `type-${item.releaseType}` : ''} status-${item.status}`}>
    <span class="when">{item.time ?? tr('All day')}</span>
    <span class="name">{#if link}<a href={libraryHash(item.domain,item.libraryId)}>{item.title}</a>{:else}{item.title}{/if}</span>
    <span class="detail">{item.detail}{#if item.marker} · <strong>{item.marker}</strong>{/if}</span>
    <span class="status"><span aria-hidden="true">{statusMark[item.status]}</span> <span class:sr-only={compact && !colorImpairedDomains.includes(item.domain)}>{item.statusLabel}</span></span>
    {#if queued || searching}
      <a class="queue" href={hashFor('activity')}>{queued?tr('In download queue'):tr('Search in progress')}</a>
    {/if}
    {#if link}
      <button class="search" type="button" aria-label={tr('Search releases for {0} · {1}', { 0: item.title, 1: item.detail })}
        onclick={e=>openSearch(item.key,e.currentTarget)}>{tr("Search releases")}</button>
    {/if}
  </li>
{/snippet}

<section class="calendar" aria-labelledby="calendar-heading" {@attach onEscape(closeDay)}>
  <h1 id="calendar-heading">{tr("Calendar")}</h1>
  {#if (showsTv && tvClock?.fallback) || (showsMovies && movieClock?.fallback)}
    <p role="alert">{tr("This browser does not recognize a saved time zone. Calendar uses UTC for that library. You can change the zone in UI settings.")}</p>
  {/if}
  <div class="toolbar">
    <div role="group" aria-label={tr("Calendar navigation")}>
      <button disabled={loading} onclick={() => go(-1)}>{tr(unit === 'week' ? 'Previous week' : 'Previous month')}</button>
      <button disabled={loading} onclick={goToday}>{tr("Today")}</button>
      <button disabled={loading} onclick={() => go(1)}>{tr(unit === 'week' ? 'Next week' : 'Next month')}</button>
    </div>
    <h2 id="calendar-range" aria-live="polite">{title}</h2>
    <nav aria-label={tr("Calendar view")}><button aria-pressed={mode === 'month'} onclick={() => changeView('month')}>{tr("Month")}</button><button aria-pressed={mode === 'week'} onclick={() => changeView('week')}>{tr("Week")}</button><button aria-pressed={mode === 'agenda'} onclick={() => changeView('agenda')}>{tr("Agenda")}</button></nav>
    <nav aria-label={tr("Calendar media")}><button aria-pressed={scope === 'tv'} onclick={() => changeScope('tv')}>{tr("TV")}</button><button aria-pressed={scope === 'movies'} onclick={() => changeScope('movies')}>{tr("Movies")}</button><button aria-pressed={scope === 'both'} onclick={() => changeScope('both')}>{tr("Both")}</button></nav>
  </div>

  <form class="filters" aria-label={tr("Calendar filters")} onsubmit={(event) => event.preventDefault()}>
    <label class="calendar-search">{tr("Search visible titles")}<input type="search" maxlength="120" bind:value={search} /></label>
    <label class="check"><input type="checkbox"
      checked={scope === 'movies' ? options.moviesUnmonitored : options.unmonitored}
      indeterminate={scope === 'both' && options.unmonitored !== options.moviesUnmonitored}
      onchange={e=>setOption({...(showsTv ? {unmonitored:e.currentTarget.checked}:{}), ...(showsMovies ? {moviesUnmonitored:e.currentTarget.checked}:{})})}/> {tr("Include unmonitored")}</label>
    {#if showsTv}
      <label class="check"><input type="checkbox" checked={options.premieresOnly} onchange={e=>setOption({premieresOnly:e.currentTarget.checked})}/> {tr("Season premieres only")}</label>
      <label class="check"><input type="checkbox" checked={options.allDay} onchange={e=>setOption({allDay:e.currentTarget.checked})}/> {tr("All-day TV feed (UTC)")}</label>
    {/if}
    {#if showsTv}<label class="check"><input type="checkbox" checked={options.specials} onchange={(e) => setOption({ specials: e.currentTarget.checked })} /> {tr("Include specials")}</label>{/if}
    {#if showsMovies}
      <fieldset><legend>{tr("Movie release types")}</legend>
        {#each RELEASE_TYPES as type (type)}<label class="check"><input type="checkbox" checked={options.releaseTypes.includes(type)} onchange={(e) => toggleRelease(type, e.currentTarget.checked)} /> <span class={`swatch type-${type}`} aria-hidden="true"></span>{tr(RELEASE_LABELS[type])}</label>{/each}
      </fieldset>
    {/if}
    {#each domains as domain}
      {#if scope === 'both' || scope === domain}
        <details ontoggle={e=>{if(e.currentTarget.open && !choices[domain])void readTags(domain);}}>
          <summary>{DOMAIN_NAMES[domain]} {tr("tags (")}{options.tags[domain].length || 'all'})</summary>
          {#if readingTags[domain]}<p role="status">{tr("Loading tags…")}</p>
          {:else if tagErrors[domain]}<p role="alert">{tagErrors[domain]}</p><button type="button" onclick={()=>readTags(domain)}>{tr("Retry tags")}</button>
          {:else if choices[domain]?.length}
            <fieldset><legend>{tr("Match any")} {DOMAIN_NAMES[domain]} {tr("tag (up to 64)")}</legend>
            {#each choices[domain] ?? [] as tag (tag.id)}
              {@const checked = options.tags[domain].includes(tag.id)}
              <label class="check"><input type="checkbox" {checked} disabled={!checked && options.tags[domain].length>=64} onchange={e=>toggleTag(domain,tag.id,e.currentTarget.checked)} />{tag.label}</label>
            {/each}
            </fieldset>
          {:else}<p>{tr("No tags configured.")}</p>{/if}
        </details>
      {/if}
    {/each}
    <button type="button" disabled={loading} onclick={() => load()}>{tr("Refresh calendar")}</button>
  </form>

  <details class="preferences">
    <summary>{tr("Calendar preferences")}</summary>
    <p>{tr("Remember the view, media, monitoring, specials, premieres, TV feed and release types in this browser. Dates, title searches and tags reset on the next visit.")}</p>
    <div class="actions"><button onclick={()=>saveDefaults()}>{tr("Save calendar options")}</button>
      <button onclick={()=>saveDefaults(true)}>{tr("Remove saved options")}</button></div>
    {#if preferenceNotice}<p role="status">{preferenceNotice}</p>{/if}
  </details>
  {#if preferenceError}<p role="alert">{preferenceError}</p>{/if}

  <section class="legend" aria-labelledby="calendar-legend-heading">
    <h2 id="calendar-legend-heading">{tr("Legend")}</h2>
    <ul>
      <li><span class="swatch tv" aria-hidden="true"></span>TV episode ({tvDisplay && tvDisplay.time_zone!=='local' ? tvDisplay.time_zone : 'local air time'})</li>
      {#each RELEASE_TYPES as type (type)}<li><span class={`swatch type-${type}`} aria-hidden="true"></span>{tr("Movie:")} {tr(RELEASE_LABELS[type])} {tr("(all day)")}</li>{/each}
      {#each Object.entries(STATUS_LABELS) as [status, label] (status)}<li><span class="mark" aria-hidden="true">{statusMark[status as CalendarStatus]}</span>{label}</li>{/each}
    </ul>
  </section>

  {#if selectedSearch}
    <section aria-labelledby="calendar-search-heading" tabindex="-1" bind:this={panel}>
      <h2 id="calendar-search-heading">{selectedSearch.title} · {selectedSearch.detail}</h2>
      <button onclick={()=>{searchKey='';opener?.focus();}}>Close release search</button>
      {#key selectedSearch.key}
        <ReleaseSearchPanel target={{media_type:selectedSearch.domain==='tv'?'episode':'movie',id:selectedSearch.targetId}} label={selectedSearch.domain==='tv'?`${selectedSearch.title} · ${selectedSearch.detail}`:selectedSearch.title} initialSearch="interactive" {onsettings} />
      {/key}
    </section>
  {/if}
  {#if loading}<p role="status">{tr("Loading calendar…")}</p>{/if}
  {#each errors as message (message)}<p role="alert" class="error">{message}</p>{/each}
  {#if errors.length}<button disabled={loading} onclick={() => load()}>{tr("Retry loading calendar")}</button>{/if}
  {#if noReleaseTypes}<p role="note">{tr("Choose at least one movie release type to show movies.")}</p>{/if}
  {#each notes as note (note)}<p role="note">{note}</p>{/each}
  {#if loadedOnce && !loading && !errors.length && visibleCount === 0}<p class="empty" role="status">{tr("Nothing scheduled in")} {title} {tr("for these filters.")}</p>{/if}

  {#if mode === 'agenda'}
    <section class="agenda" aria-label={tr("Agenda")} aria-busy={loading}>
      {#each [...groups.entries()] as [date, dayItems] (date)}
        <section aria-labelledby={`agenda-${date}`}>
          <h3 id={`agenda-${date}`}>{label(date)}{date === today && !relative ? ' (today)' : ''}</h3>
          <ul aria-label={tr('Entries for {date}', { date: label(date) })}>{#each dayItems as item (item.key)}{@render entry(item, false, true)}{/each}</ul>
        </section>
      {/each}
    </section>
  {:else}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (The scroll region needs keyboard access independently of the grid's day navigation.) -->
    <div class="grid-scroll" role="region" aria-label={tr("Calendar grid")} tabindex="0">
      <table role="grid" aria-labelledby="calendar-range" aria-describedby="calendar-keys" aria-busy={loading} bind:this={grid}>
        <thead><tr>
          {#each clock?.weekdays ?? WEEKDAYS as name, column (name)}
            <th scope="col" abbr={name}>{mode === 'week' && clock ? clock.header(weeks[0][column]) : name.slice(0, 3)}</th>
          {/each}
        </tr></thead>
        <tbody>
          {#each weeks as week (week[0])}
            <tr>
              {#each week as date (date)}
                {@const dayItems = groups.get(date) ?? []}
                <td role="gridcell" aria-selected={selectedDate === date} class:outside={mode === 'month' && date.slice(0, 7) !== anchor.slice(0, 7)} class:today={date === today}>
                  <button class="day" type="button" data-date={date} tabindex={date === focusDate ? 0 : -1} aria-current={date === today ? 'date' : undefined}
                    aria-label={`${label(date)}${date === today && !relative ? ' (today)' : ''}: ${countLabel(dayItems.length)}`}
                    onclick={() => selectDay(date)} onkeydown={(event) => dayKey(event, date)} onfocus={() => { focusDate = date; }}>{Number(date.slice(8))}{#if dayItems.length}<span class="day-count" aria-hidden="true">{dayItems.length}</span>{/if}</button>
                  {#if dayItems.length}
                    <ul>{#each (mode === 'month' ? dayItems.slice(0, MONTH_CELL_ENTRIES) : dayItems) as item (item.key)}{@render entry(item, mode === 'month')}{/each}</ul>
                    {#if mode === 'month' && dayItems.length > MONTH_CELL_ENTRIES}<p class="more">+{dayItems.length - MONTH_CELL_ENTRIES} {tr("more")}</p>{/if}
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

  {#if selectedDate && mode !== 'agenda'}
    {@const dayItems = groups.get(selectedDate) ?? []}
    <section class="details" aria-labelledby="calendar-day-heading">
      <h2 id="calendar-day-heading">{label(selectedDate)}</h2>
      {#if dayItems.length}<ul aria-label={tr('Entries for {date}', { date: label(selectedDate) })}>{#each dayItems as item (item.key)}{@render entry(item, false, true)}{/each}</ul>
      {:else}<p>{tr("Nothing scheduled on this day.")}</p>{/if}
      <button type="button" onclick={closeDay}>{tr("Close day details")}</button>
    </section>
  {/if}

  <section class="feeds" aria-labelledby="calendar-feeds-heading">
    <h2 id="calendar-feeds-heading">iCalendar feeds</h2>
    {#if installedFiles()}
      <p class="muted">{tr("Download a snapshot from 7 days back to 28 days ahead (UTC). All filters except the title search apply. To keep a calendar app up to date, subscribe with an application key instead.")}</p>
    {:else}
      <p class="muted">{tr("Subscriptions follow the filters except the visible title search, cover 7 days back to 28 days ahead (UTC dates), and are reachable only where this page is. No credentials are added to the link.")}</p>
    {/if}
    {#each feeds as feed (feed.domain)}
      <div class="feed">
        {#if installedFiles() && feed.path}
          <button type="button" disabled={downloading} onclick={() => exportCalendar(feed.path!, feed.domain)}>{tr("Download")} {DOMAIN_NAMES[feed.domain]} {tr("calendar")}</button>
          <CalendarSubscribe domain={feed.domain} {options} />
        {:else if feed.url}
          <label>{tr('{domain} feed link', { domain: tr(DOMAIN_NAMES[feed.domain]) })}<input readonly value={feed.url} onfocus={(e) => e.currentTarget.select()} /></label>
          <button type="button" onclick={() => copy(feed.url!, feed.domain)}>{tr("Copy")} {tr('{domain} feed link', { domain: tr(DOMAIN_NAMES[feed.domain]) })}</button>
          {#if feed.webcal}<a href={feed.webcal}>{tr("Subscribe to")} {DOMAIN_NAMES[feed.domain]} {tr("feed")}</a>{/if}
        {:else}<p>{DOMAIN_NAMES[feed.domain]} {tr("feed needs at least one release type.")}</p>{/if}
      </div>
    {/each}
    {#if copyNotice}<p role="status">{copyNotice}</p>{/if}{#if copyError}<p role="alert" class="error">{copyError}</p>{/if}
  </section>
</section>

<style>
  .calendar{min-width:0;background:#fff;border:1px solid #cbd5de;padding:1.5rem}
  .toolbar{display:flex;flex-wrap:wrap;gap:1rem;align-items:center;justify-content:space-between}
  .toolbar nav,.toolbar [role="group"]{display:flex;flex-wrap:wrap;gap:.5rem}
  .toolbar h2{margin:0;font-size:1.25rem}
  .filters{display:flex;flex-wrap:wrap;gap:.8rem;align-items:end;max-width:none;margin:1rem 0}
  .calendar-search,.filters details{grid-column:1 / -1;min-width:0;max-width:100%;overflow-wrap:anywhere}
  .filters summary{cursor:pointer;padding-block:.6rem}
  .filters fieldset{display:flex;flex-wrap:wrap;gap:0 .8rem;min-width:0;margin:0;border:1px solid #dce3e9;padding:0 .7rem}
  .check{display:inline-flex;align-items:center;gap:.35rem;min-height:2.75rem;font-weight:600;cursor:pointer}
  .check input{flex:none;width:1.15rem;height:1.15rem;margin:0;padding:0}
  .legend h2{font-size:1rem;margin:.5rem 0}
  .legend ul{display:flex;flex-wrap:wrap;gap:.4rem 1rem;list-style:none;padding:0;margin:0 0 1rem}
  .legend li{display:inline-flex;align-items:center;gap:.35rem;font-size:.85rem}
  .swatch{display:inline-block;flex:none;width:.9rem;height:.9rem;border-left:4px solid #245ba8;background:#e8f0fb}
  .swatch.type-in_cinemas{border-color:#8a3ab9;background:#f4eafa}
  .swatch.type-digital{border-color:#1f7a6a;background:#e6f5f2}
  .swatch.type-physical{border-color:#a35a00;background:#fbefe0}
  .mark{display:inline-block;min-width:1rem;text-align:center;font-weight:700}
  .preferences summary{padding:.6rem 0;cursor:pointer}
  .entry a{color:var(--link, #164f95)}
  .search,.queue{grid-column:1/-1;justify-self:start;max-width:100%;margin:.25rem 0}
  .day-count{display:none}
  .grid-scroll{position:relative;overflow-x:auto;container-type:inline-size}
  table{border-collapse:collapse;width:100%;table-layout:fixed;min-width:640px}
  th{font-size:.85rem;padding:.3rem;border-bottom:1px solid #cbd5de}
  td{vertical-align:top;border:1px solid #dce3e9;padding:.25rem;height:6.5rem}
  td.outside{background:#f6f8fa;color:#5b6773}
  td.today{box-shadow:inset 0 0 0 2px #245ba8}
  td[aria-selected="true"]{background:#eef4fc}
  .day{min-width:2rem;padding:.1rem .4rem;font-weight:600}
  .day:focus-visible{outline-offset:1px}
  td ul,.agenda ul,.details ul{list-style:none;padding:0;margin:.25rem 0 0}
  .entry{display:grid;grid-template-columns:auto 1fr;gap:0 .35rem;font-size:.8rem;border-left:4px solid #245ba8;background:#e8f0fb;padding:.15rem .3rem;margin-bottom:.2rem;overflow-wrap:anywhere}
  .entry.type-in_cinemas{border-color:#8a3ab9;background:#f4eafa}
  .entry.type-digital{border-color:#1f7a6a;background:#e6f5f2}
  .entry.type-physical{border-color:#a35a00;background:#fbefe0}
  .entry.status-unmonitored{opacity:.75;border-left-style:dashed}
  .entry.enhanced{border-left-width:6px;outline:1px solid currentColor;outline-offset:-1px;color:var(--ink, #15212b);opacity:1}
  .entry.enhanced.type-in_cinemas{border-left-style:double}
  .entry.enhanced.type-digital{border-left-style:dashed}
  .entry.enhanced.type-physical{border-left-style:dotted}
  .entry.enhanced .status{font-weight:700}
  .entry .name{font-weight:600}
  .entry .detail,.entry .status{grid-column:1 / -1}
  td .entry{display:flex;flex-direction:column}
  .agenda .entry,.details .entry{font-size:.95rem;grid-template-columns:5rem 1fr}
  .agenda h3{font-size:1rem;margin:1rem 0 .25rem}
  .more{font-size:.75rem;margin:.1rem 0}
  .details,.feeds{border-top:2px solid #245ba8;margin-top:1.5rem;padding-top:1rem}
  .feed{display:flex;flex-wrap:wrap;gap:.6rem;align-items:end;margin:.6rem 0}
  .feed label{flex:1 1 24rem;min-width:0;grid-template-columns:minmax(0,1fr)}
  .feed input{min-width:0}
  .empty{font-style:italic}
  .sr-only{position:absolute;width:1px;height:1px;padding:0;margin:-1px;overflow:hidden;clip:rect(0,0,0,0);white-space:nowrap;border:0}
  @media(max-width:800px){.calendar{padding:1rem}td{height:auto}}
  @media(max-width:650px){
    .toolbar{display:grid;grid-template-columns:minmax(0,1fr);gap:.6rem}
    .toolbar button{flex:1 1 auto;padding-inline:.35rem}
    button,.feed a{min-height:2.75rem}
    .feed a{display:inline-flex;align-items:center}
    .day{min-width:2.75rem}
    .filters{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:.5rem}
    .filters fieldset,.filters button{grid-column:1 / -1;justify-self:stretch}
  }
  @container(max-width:640px){
    table{min-width:0}
    td,th{height:auto;padding:.08rem;text-align:center}
    th{font-size:.8rem}
    td ul,td .more{display:none}
    .day{width:100%;min-width:0;min-height:2.75rem;padding:.1rem}
    .day-count{display:block;color:#174e85;font-size:.78rem;background:#d9eafb;border-radius:.25rem}
  }
</style>
