<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import type { IndexerOptions, MediaDomain, RssSchedule } from './api.generated';
  import { getIndexerOptions, saveIndexerOptions, listRssSchedules, saveRssSchedule, type SettingsWriteState } from './api';
  import {
    RSS_MIN_INTERVAL_MINUTES,
    RSS_MAX_INTERVAL_MINUTES,
    defaultRssIntervalMinutes,
    planRssIntervalUpdates,
    summarizeDomainRssSchedules,
    validateRssIntervalMinutes,
  } from './rss-options';
  import { hashFor } from './routes';

  const tr = useTranslation();

  let { locked, onwrite }: { locked: boolean; onwrite: (state: SettingsWriteState) => void } = $props();
  let domain = $state<MediaDomain>('tv'), draft = $state<IndexerOptions | null>(null);
  let loading = $state(false), dirty = $state(false), conflict = $state(false);
  let write = $state<SettingsWriteState>('idle'), error = $state(''), notice = $state('');
  let rssSchedules = $state<RssSchedule[]>([]), rssLoaded = $state(false);
  let rssMinutes = $state<number>(defaultRssIntervalMinutes('tv'));
  let rssDirty = $state(false), rssConflict = $state(false);
  let rssWrite = $state<SettingsWriteState>('idle'), rssError = $state(''), rssNotice = $state('');
  const rssSummary = $derived(summarizeDomainRssSchedules(domain, rssSchedules));
  const combinedWrite = $derived<SettingsWriteState>(
    write === 'busy' || rssWrite === 'busy'
      ? 'busy'
      : write === 'uncertain' || rssWrite === 'uncertain'
        ? 'uncertain'
        : 'idle',
  );
  const busy = $derived(locked || loading || combinedWrite === 'busy');
  const disabled = $derived(busy || conflict || write === 'uncertain');
  const rssDisabled = $derived(busy || rssConflict || rssWrite === 'uncertain' || rssSummary.schedules.length === 0);
  $effect(() => onwrite(combinedWrite));

  async function load(next = domain) {
    if (busy || ((dirty || rssDirty) && !await confirmAction('Discard unsaved indexer options and load the saved settings?'))) return;
    if (next !== domain) {
      domain = next;
      draft = null;
      dirty = conflict = false;
      rssDirty = rssConflict = false;
      rssMinutes = defaultRssIntervalMinutes(domain);
    }
    loading = true;
    error = notice = '';
    rssError = rssNotice = '';
    const [result, schedulesResult] = await Promise.all([getIndexerOptions(domain), listRssSchedules()]);
    loading = false;
    if (schedulesResult.ok) {
      rssSchedules = schedulesResult.data;
      rssLoaded = true;
      rssMinutes = summarizeDomainRssSchedules(domain, schedulesResult.data).intervalMinutes;
      if (rssWrite === 'uncertain') rssNotice = 'Saved RSS schedules loaded. Review the interval before making another change.';
      rssWrite = 'idle';
      rssDirty = rssConflict = false;
    } else {
      rssError = `Could not load RSS sync schedules. ${schedulesResult.error}`;
    }
    if (!result.ok) { error = `Could not load indexer options. ${result.error}`; return; }
    draft = result.data;
    if (write === 'uncertain') notice = 'Saved settings loaded. Review them before making another change.';
    write = 'idle';
    dirty = conflict = false;
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!draft || !dirty || disabled) return;
    error = notice = '';
    const tags = draft.whitelisted_hardcoded_subs;
    if (tags && (new TextEncoder().encode(tags).length > 1024 || /[\u0000-\u001f\u007f-\u009f]/.test(tags) ||
        tags.split(',').some(tag => !tag.trim() || [...tag].length > 64))) {
      error = 'Separate nonempty subtitle tags with commas. Use up to 64 characters per tag and 1,024 bytes in total.';
      return;
    }
    write = 'busy';
    const result = await saveIndexerOptions(domain, draft);
    write = 'idle';
    if (!result.ok) {
      if (result.status === 409) conflict = true;
      else if (!result.status || result.status === 408 || result.status >= 500) write = 'uncertain';
      if (!conflict) error = result.error;
      return;
    }
    draft = result.data;
    dirty = false;
    notice = `${domain === 'tv' ? 'TV' : 'Movie'} indexer options saved.`;
  }

  async function saveRss(event: SubmitEvent) {
    event.preventDefault();
    if (!rssDirty || rssDisabled) return;
    rssError = rssNotice = '';
    const minutes = Number(rssMinutes);
    const problem = validateRssIntervalMinutes(minutes);
    if (problem) {
      rssError = problem;
      return;
    }
    const updates = planRssIntervalUpdates(domain, rssSchedules, minutes);
    if (!updates.length) return;
    rssWrite = 'busy';
    const updatedById = new Map<string, RssSchedule>();
    for (const input of updates) {
      const result = await saveRssSchedule(input);
      if (!result.ok) {
        if (updatedById.size > 0) {
          rssSchedules = rssSchedules.map(item => updatedById.get(item.id) ?? item);
        }
        rssWrite = 'idle';
        if (result.status === 409) rssConflict = true;
        else if (!result.status || result.status === 408 || result.status >= 500) rssWrite = 'uncertain';
        if (!rssConflict) rssError = result.error;
        return;
      }
      updatedById.set(result.data.id, result.data);
    }
    rssSchedules = rssSchedules.map(item => updatedById.get(item.id) ?? item);
    rssWrite = 'idle';
    rssDirty = false;
    rssNotice = `${domain === 'tv' ? 'TV' : 'Movie'} RSS sync interval saved (${minutes} minutes).`;
  }
</script>

<svelte:window onbeforeunload={event=>{if(dirty || rssDirty || combinedWrite !== 'idle'){event.preventDefault();event.returnValue='';}}}/>
<details class="surface" ontoggle={event=>{if(event.currentTarget.open && !draft)void load();}}>
  <summary>{tr("Global indexer options")}{combinedWrite === 'uncertain' ? ' · Check pending change' : (dirty || rssDirty) ? ' · Unsaved changes' : ''}</summary>
  <section aria-label={tr("Global indexer options")}>
    <div class="actions">
      <label>{tr("Indexer library")}
        <select value={domain} disabled={busy || combinedWrite === 'uncertain'} onchange={event=>{
          void load(event.currentTarget.value as MediaDomain);
          event.currentTarget.value = domain;
        }}>
          <option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option>
        </select>
      </label>
      <button disabled={busy} onclick={()=>load()}>{tr("Reload indexer options")}</button>
    </div>
    {#if loading || combinedWrite === 'busy'}<p role="status">{loading ? tr('Loading') : tr('Saving')} {tr("indexer options…")}</p>{/if}
    {#if error}<p role="alert">{tr(error)}</p>{/if}
    {#if conflict}<p role="alert">{tr("These options changed elsewhere. Reload before saving again.")}</p>{/if}
    {#if write === 'uncertain'}<p role="alert">{tr("Save outcome unknown. Reload indexer options to check the saved values.")}</p>{/if}
    {#if notice}<p role="status">{tr(notice)}</p>{/if}
    {#if draft}
      <form onsubmit={save} oninput={()=>{dirty=true;notice=error='';}}>
        <fieldset disabled={disabled}>
          <legend>{domain === 'tv' ? tr('TV') : tr('Movie')} {tr("release limits · Revision")} {draft.revision}</legend>
          <p>Use 0 for no limit. Minimum age and retention apply only to Usenet. Maximum size applies to Usenet and torrents.</p>
          <div class="limits">
            <label>{tr("Minimum age (minutes)")}<input type="number" required min="0" max="2147483647" step="1" bind:value={draft.minimum_age_minutes} /></label>
            <label>{tr("Retention (days)")}<input type="number" required min="0" max="2147483647" step="1" bind:value={draft.retention_days} /></label>
            <label>{tr("Maximum size (MiB)")}<input type="number" required min="0" max="2147483647" step="1" bind:value={draft.maximum_size_mib} /></label>
          </div>
          {#if domain === 'movies'}
            <label class="check"><input type="checkbox" bind:checked={draft.prefer_indexer_flags} />{tr("Prefer releases with indexer flags")}</label>
            <label class="check"><input type="checkbox" bind:checked={draft.allow_hardcoded_subs} />{tr("Allow hardcoded subtitles")}</label>
            <label>{tr("Allowed hardcoded subtitle tags")}<input maxlength="1024" bind:value={draft.whitelisted_hardcoded_subs} aria-describedby="subtitle-tag-help" /></label>
            <p id="subtitle-tag-help">{tr("When hardcoded subtitles are blocked, allow exceptions by entering comma-separated tags such as KORSUB.")}</p>
          {/if}
          <button aria-keyshortcuts="Control+s Meta+s" class="primary" disabled={!dirty}>{tr("Save indexer options")}</button>
        </fieldset>
      </form>
    {/if}
    {#if rssError}<p role="alert">{tr(rssError)}</p>{/if}
    {#if rssConflict}<p role="alert">{tr("RSS schedules changed elsewhere. Reload indexer options before saving again.")}</p>{/if}
    {#if rssWrite === 'uncertain'}<p role="alert">{tr("RSS sync interval save outcome unknown. Reload indexer options to check the saved schedules.")}</p>{/if}
    {#if rssNotice}<p role="status">{tr(rssNotice)}</p>{/if}
    {#if rssLoaded}
      <form onsubmit={saveRss} oninput={()=>{rssDirty=true;rssNotice=rssError='';}}>
        <fieldset disabled={rssDisabled}>
          <legend>{domain === 'tv' ? tr('TV') : tr('Movie')} {tr("RSS sync interval")}</legend>
          {#if rssSummary.schedules.length > 0}
            <p>{rssSummary.schedules.length} {rssSummary.schedules.length === 1 ? tr('schedule') : tr('schedules')} ({rssSummary.enabledCount} {tr('enabled')}, {rssSummary.disabledCount} {tr('paused')}). {tr("Saving updates the interval while keeping each schedule’s enabled state unchanged.")}</p>
            {#if rssSummary.mixed}
              <p>{tr("Schedules currently use different intervals")} ({rssSummary.minMinutes}–{rssSummary.maxMinutes} {tr("minutes")}).</p>
            {/if}
          {:else}
            <p>{tr("No saved RSS schedules for this library yet.")} {tr("Default interval:")} {defaultRssIntervalMinutes(domain)} {tr("minutes.")}</p>
          {/if}
          <label>{tr("RSS sync interval (minutes)")}<input type="number" required min={RSS_MIN_INTERVAL_MINUTES} max={RSS_MAX_INTERVAL_MINUTES} step="1" bind:value={rssMinutes} /></label>
          <p>{tr("Allowed range: 10 to 1,440 minutes. For per-indexer schedules and manual runs, open")} <a href={hashFor('rss')}>{tr("System → RSS")}</a>.</p>
          <button aria-keyshortcuts="Control+s Meta+s" class="primary" disabled={!rssDirty || rssSummary.schedules.length === 0}>{tr("Save RSS sync interval")}</button>
        </fieldset>
      </form>
    {/if}
  </section>
</details>

<style>
  summary{cursor:pointer;font-weight:600}
  .actions{margin-block:1rem;align-items:end;flex-wrap:wrap}
  fieldset,.limits{display:grid;gap:.8rem;min-width:0}
  fieldset{grid-template-columns:minmax(0,1fr);border:1px solid #cbd5de;padding:1rem;margin:0}
  .limits{grid-template-columns:repeat(auto-fit,minmax(min(12rem,100%),1fr))}
  legend{font-weight:600}
  fieldset p{margin:0;font-size:.9rem}
  label,input,select{min-width:0}
  .check{display:flex;align-items:center;gap:.6rem}
  .check input{width:auto}
  fieldset button{justify-self:start}
</style>
