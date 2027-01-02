<script lang="ts">
  import { untrack } from 'svelte';
  import { useTranslation } from './i18n';
  const tr = useTranslation();
  // A live feed link for a calendar app. hrrdarr stores application keys hashed, so the key is
  // entered here; it stays in this component and is dropped when the section closes.
  import { appAddress } from './api';
  import type { MediaDomain } from './api.generated';
  import {
    FEED_FUTURE_DAYS,
    FEED_PAST_DAYS,
    subscriptionUrl,
    validateFeedWindow,
    type CalendarOptions,
  } from './calendar-view';
  import { onEscape } from './confirmation';
  import { hashFor } from './routes';

  const { domain, options }: { domain: MediaDomain; options: CalendarOptions } = $props();
  const uid = $props.id();
  const name = $derived(domain === 'tv' ? 'TV' : 'Movies');
  const application = $derived(domain === 'tv' ? 'Sonarr' : 'Radarr');
  const HIDDEN_KEY = '••••••••';
  let open = $state(false), key = $state(''), shown = $state(false), notice = $state(''), error = $state('');
  let pastDaysInput = $state(untrack(() => String(options.pastDays ?? FEED_PAST_DAYS)));
  let futureDaysInput = $state(untrack(() => String(options.futureDays ?? FEED_FUTURE_DAYS)));
  let opener = $state<HTMLButtonElement>();

  function parseDays(raw: string | number | null | undefined): number {
    const trimmed = String(raw ?? '').trim();
    if (!/^\d+$/.test(trimmed)) return Number.NaN;
    return Number(trimmed);
  }

  const pastDays = $derived(parseDays(pastDaysInput));
  const futureDays = $derived(parseDays(futureDaysInput));
  const windowError = $derived(validateFeedWindow(pastDays, futureDays));
  const effectiveOptions = $derived<CalendarOptions>({
    ...options,
    pastDays,
    futureDays,
  });
  const link = $derived(
    key.trim() && !windowError
      ? subscriptionUrl(domain, effectiveOptions, appAddress().replace(/\/$/, ''), key.trim())
      : null,
  );
  // The key is the last parameter, so hiding it never touches a filter.
  const visible = $derived(link && (shown ? link : link.slice(0, link.lastIndexOf('apikey=') + 7) + HIDDEN_KEY));

  function openPanel() {
    pastDaysInput = String(options.pastDays ?? FEED_PAST_DAYS);
    futureDaysInput = String(options.futureDays ?? FEED_FUTURE_DAYS);
    open = true;
  }

  function close() {
    open = false; key = ''; shown = false; notice = error = '';
    opener?.focus();
  }
  async function copy() {
    if (!link) return;
    notice = error = '';
    try { await navigator.clipboard.writeText(link); notice = `${name} subscription link copied.`; }
    catch { shown = true; error = 'Copying is not available here. Select the link and copy it.'; }
  }
</script>

<button type="button" bind:this={opener} aria-expanded={open} aria-controls={`${uid}-subscribe`} onclick={() => open ? close() : openPanel()}>{tr("Subscribe to")} {name} {tr("calendar")}</button>
<div id={`${uid}-subscribe`} class="subscribe" hidden={!open}>
  {#if open}
    <div role="group" aria-label={tr('{0} calendar subscription', { 0: name })} {@attach onEscape(close)}>
      <p>Paste your {application} {tr("application key to get a link that calendar apps can refresh on their own. Keys are shown only when created. Create or replace one in")} <a href={hashFor('general')}>{tr("Settings → General")}</a>{tr("; replacing it breaks links that use the old one.")}</p>
      <div class="window-inputs">
        <label>
          {tr('Past days')}
          <input
            type="number"
            min="0"
            max="365"
            step="1"
            inputmode="numeric"
            value={pastDaysInput}
            oninput={(e) => { pastDaysInput = e.currentTarget.value; notice = error = ''; }}
          />
        </label>
        <label>
          {tr('Future days')}
          <input
            type="number"
            min="0"
            max="365"
            step="1"
            inputmode="numeric"
            value={futureDaysInput}
            oninput={(e) => { futureDaysInput = e.currentTarget.value; notice = error = ''; }}
          />
        </label>
      </div>
      {#if windowError}
        <p role="alert" class="error">{tr(windowError)}</p>
      {/if}
      <label>{application} {tr("application key")}<input type={shown ? 'text' : 'password'} bind:value={key} oninput={() => notice = error = ''} autocomplete="off" spellcheck="false" maxlength="256" /></label>
      {#if link}
        <p role="note"><strong>{tr("This link contains the key.")}</strong> {tr("Anyone who has it can use hrrdarr's")} {application} {tr("API with full access, so share it only with your own calendar app.")}</p>
        <label>{name} {tr("subscription link")}<input readonly value={visible} onfocus={e => e.currentTarget.select()} /></label>
        <div class="actions">
          <button type="button" onclick={copy}>{tr("Copy")} {name} {tr("subscription link")}</button>
          <button type="button" aria-pressed={shown} onclick={() => shown = !shown}>{shown ? tr('Hide key') : tr('Show key')}</button>
        </div>
      {:else if key.trim() && !windowError}
        <p role="alert">{tr("Choose at least one release type first.")}</p>
      {/if}
      <p class="muted">
        {#if !windowError}
          {tr('The link covers')} {pastDays} {tr('days back to')} {futureDays} {tr('days ahead and keeps the filters you have now: unmonitored titles, tags')}{domain === 'tv' ? ', premieres only and all-day events' : ' and release types'}.
        {:else}
          {tr('Adjust past days and future days within the 366-date window to build the subscription link.')}
        {/if}
        {' '}{domain === 'tv' ? tr('Specials are always included, and the title search does not carry over.') : tr('A movie with one release in that range also lists its other release dates. The title search does not carry over.')}
      </p>
      {#if notice}<p role="status">{tr(notice)}</p>{/if}
      {#if error}<p role="alert" class="error">{tr(error)}</p>{/if}
    </div>
  {/if}
</div>

<style>
  .subscribe { flex: 1 1 100%; min-width: 0; }
  .subscribe > div { display: grid; gap: .6rem; max-width: 46rem; padding: .8rem; border: 1px solid #cbd5de; }
  .window-inputs { display: flex; flex-wrap: wrap; gap: .75rem; }
  .window-inputs label { flex: 1 1 9rem; }
  label { grid-template-columns: minmax(0, 1fr); }
  p { margin: 0; }
</style>
