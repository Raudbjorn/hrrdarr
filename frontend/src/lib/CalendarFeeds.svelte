<script lang="ts">
  import { useTranslation } from './i18n';
  import { downloadFile, installedFiles } from './api';
  import type { MediaDomain } from './api.generated';
  import CalendarSubscribe from './CalendarSubscribe.svelte';
  import {
    feedPath,
    validateFeedWindow,
    webcalUrl,
    type CalendarOptions,
  } from './calendar-view';

  const tr = useTranslation();
  const DOMAIN_NAMES: Record<MediaDomain, string> = { tv: 'TV', movies: 'Movies' };

  let {
    showsTv,
    showsMovies,
    options,
    pastDaysInput = $bindable(),
    futureDaysInput = $bindable(),
  }: {
    showsTv: boolean;
    showsMovies: boolean;
    options: CalendarOptions;
    pastDaysInput: string;
    futureDaysInput: string;
  } = $props();

  let downloading = $state(false);
  let copyNotice = $state('');
  let copyError = $state('');

  function parseDayInput(raw: string | number | null | undefined): number {
    const trimmed = String(raw ?? '').trim();
    return /^\d+$/.test(trimmed) ? Number(trimmed) : Number.NaN;
  }

  const parsedPastDays = $derived(parseDayInput(pastDaysInput));
  const parsedFutureDays = $derived(parseDayInput(futureDaysInput));
  const feedWindowError = $derived(validateFeedWindow(parsedPastDays, parsedFutureDays));
  const effectiveFeedOptions = $derived<CalendarOptions>({
    ...options,
    pastDays: parsedPastDays,
    futureDays: parsedFutureDays,
  });

  const feeds = $derived(
    (['tv', 'movies'] as MediaDomain[])
      .filter((d) => (d === 'tv' ? showsTv : showsMovies))
      .map((domain) => {
        const path = feedPath(domain, effectiveFeedOptions);
        const url = path && typeof location !== 'undefined' ? `${location.origin}${path}` : null;
        return { domain, path, url, webcal: url ? webcalUrl(url) : null };
      }),
  );

  async function exportCalendar(path: string, domain: MediaDomain) {
    if (downloading) return;
    downloading = true;
    copyError = '';
    if (!(await downloadFile(path, domain + '.ics'))) {
      copyError = 'Calendar download failed. Check your session and calendar dates.';
    }
    downloading = false;
  }

  async function copy(url: string, domain: MediaDomain) {
    copyNotice = '';
    copyError = '';
    try {
      await navigator.clipboard.writeText(url);
      copyNotice = `${DOMAIN_NAMES[domain]} feed link copied.`;
    } catch {
      copyError = 'Copying is not available here; select the link text and copy it manually.';
    }
  }
</script>

<section class="feeds" aria-labelledby="calendar-feeds-heading">
  <h2 id="calendar-feeds-heading">iCalendar feeds</h2>
  <div class="feed-window">
    <label>
      {tr('Feed past days')}
      <input type="number" min="0" max="365" step="1" inputmode="numeric" value={pastDaysInput} oninput={(e) => { pastDaysInput = e.currentTarget.value; }} />
    </label>
    <label>
      {tr('Feed future days')}
      <input type="number" min="0" max="365" step="1" inputmode="numeric" value={futureDaysInput} oninput={(e) => { futureDaysInput = e.currentTarget.value; }} />
    </label>
  </div>
  {#if feedWindowError}<p role="alert" class="error">{tr(feedWindowError)}</p>{/if}
  {#if installedFiles()}
    <p class="muted">{tr('Download a snapshot covering')} {!feedWindowError ? `${parsedPastDays} days back to ${parsedFutureDays} days ahead` : 'the selected range'} (UTC). {tr('All filters except the title search apply. To keep a calendar app up to date, subscribe with an application key instead.')}</p>
  {:else}
    <p class="muted">{tr('Subscriptions follow the filters except the visible title search, cover')} {!feedWindowError ? `${parsedPastDays} days back to ${parsedFutureDays} days ahead` : 'the selected range'} (UTC dates), {tr('and are reachable only where this page is. No credentials are added to the link.')}</p>
  {/if}
  {#each feeds as feed (feed.domain)}
    <div class="feed">
      {#if installedFiles() && feed.path}
        <button type="button" disabled={downloading} onclick={() => exportCalendar(feed.path!, feed.domain)}>{tr('Download')} {DOMAIN_NAMES[feed.domain]} {tr('calendar')}</button>
        <CalendarSubscribe domain={feed.domain} options={effectiveFeedOptions} />
      {:else if feed.url}
        <label>{tr('{domain} feed link', { domain: tr(DOMAIN_NAMES[feed.domain]) })}<input readonly value={feed.url} onfocus={(e) => e.currentTarget.select()} /></label>
        <button type="button" onclick={() => copy(feed.url!, feed.domain)}>{tr('Copy')} {tr('{domain} feed link', { domain: tr(DOMAIN_NAMES[feed.domain]) })}</button>
        {#if feed.webcal}<a href={feed.webcal}>{tr('Subscribe to')} {DOMAIN_NAMES[feed.domain]} {tr('feed')}</a>{/if}
        <CalendarSubscribe domain={feed.domain} options={effectiveFeedOptions} />
      {:else if !feedWindowError}
        <p>{DOMAIN_NAMES[feed.domain]} {tr('feed needs at least one release type.')}</p>
      {/if}
    </div>
  {/each}
  {#if copyNotice}<p role="status">{copyNotice}</p>{/if}
  {#if copyError}<p role="alert" class="error">{copyError}</p>{/if}
</section>

<style>
  .feeds { border-top: 2px solid #245ba8; margin-top: 1.5rem; padding-top: 1rem; }
  .feed-window { display: flex; flex-wrap: wrap; gap: .75rem; margin-bottom: .6rem; max-width: 26rem; }
  .feed-window label { flex: 1 1 9rem; min-width: 0; }
  .feed { display: flex; flex-wrap: wrap; gap: .6rem; align-items: end; margin: .6rem 0; }
  .feed label { flex: 1 1 24rem; min-width: 0; grid-template-columns: minmax(0, 1fr); }
  .feed input { min-width: 0; }
  @media (max-width: 650px) {
    button, .feed a { min-height: 2.75rem; }
    .feed a { display: inline-flex; align-items: center; }
  }
</style>
