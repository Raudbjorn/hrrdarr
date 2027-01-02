<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { INTERFACE_LANGUAGES, useTranslation } from './i18n';
  import DisplayControls from './DisplayControls.svelte';
  import { columns, defaultDisplay, HEADER_COLORS, sortKeys } from './display';
  import type { HeaderColor, InterfaceLanguage, Theme, UiSettings, MediaDomain } from './api.generated';
  import { getUiSettings, saveUiSettings, type Result } from './api';
  import { hashFor } from './routes';
  import { tick, untrack } from 'svelte';

  const tr = useTranslation();

  let { initialSettings, onapply }: { initialSettings: Result<UiSettings>; onapply: (value: UiSettings) => void } = $props();
  const initial = untrack(() => initialSettings);
  const domains: MediaDomain[] = ['tv','movies'];
  let draft = $state(initial.ok ? structuredClone($state.snapshot(initial.data)) : null);
  let error = $state(initial.ok ? '' : initial.error);
  let saving = $state(false);
  let busy = $state(false), stale = $state(false), dirty = $state(false), notice = $state('');
  let conflict = $state(false);
  let failure = $state<HTMLParagraphElement>();
  let pending = $state({ tv:'', movies:'' });

  $effect(() => {
    if (!initialSettings.ok || dirty || busy) return;
    if (!draft || initialSettings.data.revision > draft.revision) {
      draft = structuredClone($state.snapshot(initialSettings.data));
      error = '';
      stale = false;
      conflict = false;
    }
  });

  function setHighContrast(domain: MediaDomain, checked: boolean) {
    if (!draft) return;
    const current = new Set(draft.color_impaired_domains);
    if (checked) current.add(domain);
    else current.delete(domain);
    draft.color_impaired_domains = [...current];
    edit();
  }
  function edit() { dirty = true; notice = ''; }
  const globalTheme = $derived<Theme>(
    draft?.library.theme ?? draft?.library.tv.display?.theme ?? draft?.library.movies.display?.theme ?? 'light',
  );
  const globalLanguage = $derived<InterfaceLanguage>(
    draft?.library.language ?? draft?.library.tv.display?.language ?? draft?.library.movies.display?.language ?? 'en',
  );
  const globalHeaderColor = $derived<HeaderColor>(draft?.library.header_color ?? 'default');
  function setGlobalTheme(next: Theme) {
    if (!draft) return;
    draft.library.theme = next;
    for (const d of domains) {
      if (draft.library[d].display) draft.library[d].display.theme = next;
    }
    edit();
  }
  function setGlobalLanguage(next: InterfaceLanguage) {
    if (!draft) return;
    draft.library.language = next;
    for (const d of domains) {
      if (draft.library[d].display) draft.library[d].display.language = next;
    }
    edit();
  }
  function setGlobalHeaderColor(next: HeaderColor) {
    if (!draft) return;
    draft.library.header_color = next;
    edit();
  }
  function updateDomainDisplay(domain: MediaDomain, nextDisplay: NonNullable<UiSettings['library']['tv']['display']>) {
    if (!draft) return;
    const shared = draft.library.language;
    if (shared && nextDisplay.language !== shared) {
      // Preserve the other library's effective language when switching to scoped choices.
      for (const d of domains) {
        const display = draft.library[d].display ?? defaultDisplay(d);
        draft.library[d].display = { ...display, language: shared };
      }
      delete draft.library.language;
    }
    draft.library[domain].display = { ...nextDisplay, theme: globalTheme };
    edit();
  }
  function add(domain: MediaDomain) {
    if (!draft) return;
    const value = pending[domain].trim();
    const filters = draft.library[domain].filters;
    if (!value || filters.includes(value)) {
      error = 'Choose a new non-empty title filter.';
      return;
    }
    filters.push(value);
    pending[domain] = '';
    error = '';
    edit();
  }
  async function submit(save: boolean) {
    if (busy || (save && (!draft || stale))) return;
    if (!save && dirty && !await confirmAction(tr('Discard unsaved UI settings and reload?'))) return;
    saving = save;
    busy = true; error = ''; notice = '';
    const result = save && draft ? await saveUiSettings(draft) : await getUiSettings();
    busy = saving = false;
    if (!result.ok) {
      if (save && (!result.status || result.status >= 500 || result.status === 409)) stale = true;
      conflict = save && result.status === 409;
      error = conflict
        ? 'Library preferences changed. Reload UI settings before saving again.'
        : result.error;
      // Save sits below the fold on phones. Keep the reason and recovery
      // action together without stealing focus from another workspace.
      await tick();
      if (failure?.getClientRects().length) {
        failure.focus({preventScroll:true});
        failure.scrollIntoView({block:'center'});
      }
      return;
    }
    draft = structuredClone(result.data);
    pending = {tv:'',movies:''};
    conflict = stale = dirty = false;
    notice = save ? 'Library preferences saved.' : 'Library preferences reloaded.';
    onapply(result.data);
  }
</script>
<svelte:window onbeforeunload={event=>{if(dirty || saving || (stale && !conflict)){event.preventDefault();event.returnValue='';}}}/>
<h1>{tr("UI settings")}</h1>
<p>{tr("Library defaults and saved filters are shared by everyone using this server. The starting library applies on the next visit without a specific library link.")}</p>
{#if busy}<p role="status">{tr("Updating preferences…")}</p>{/if}
{#if notice}<p role="status">{tr(notice)}</p>{/if}
{#if error}<p bind:this={failure} role="alert" tabindex="-1">{tr(error)}</p>{/if}
{#if stale && !conflict}<p role="alert">{tr("The saved version may have changed. Reload settings before saving again.")}</p>{/if}
<button disabled={busy} onclick={()=>submit(false)}>{tr("Reload UI settings")}</button>
{#if draft}
  <fieldset disabled={busy || stale} oninput={edit}>
    <legend>{tr("Library preferences")}</legend>
    <fieldset class="global-prefs">
      <legend>{tr("Global appearance and language")}</legend>
      <p class="hint">{tr("Theme, header color, and interface language apply across both TV and Movies.")}</p>
      <div class="fields">
        <label>{tr("Theme")}
          <select value={globalTheme} onchange={event => setGlobalTheme(event.currentTarget.value as Theme)}>
            <option value="light">{tr("Light")}</option>
            <option value="dark">{tr("Dark")}</option>
            <option value="system">{tr("Use system theme")}</option>
          </select>
        </label>
        <label>{tr("Header color")}
          <select value={globalHeaderColor} onchange={event => setGlobalHeaderColor(event.currentTarget.value as HeaderColor)}>
            {#each HEADER_COLORS as option (option.value)}
              <option value={option.value}>{tr(option.label)}</option>
            {/each}
          </select>
        </label>
        <label>{tr("Interface language")}
          <select value={draft.library.language ?? ''} onchange={event => setGlobalLanguage(event.currentTarget.value as InterfaceLanguage)}>
            <option value="" disabled>{tr("Per library")}</option>
            {#each INTERFACE_LANGUAGES as option (option.code)}
              <option value={option.code} lang={option.code}>{option.nativeName}</option>
            {/each}
          </select>
        </label>
        <label>{tr("Starting library")}<select bind:value={draft.library.default_domain}><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option></select></label>
      </div>
    </fieldset>
    {#each domains as domain}
      {@const view = draft.library[domain]}
      <fieldset>
        <legend>{domain==='tv'?tr('TV series'):tr('Movies')}</legend>
        <div class="fields">
          <label>{tr("View")}<select bind:value={view.layout}><option value="table">{tr("Table")}</option><option value="posters">{tr("Posters")}</option><option value="overview">{tr("Overview")}</option></select></label>
          <label>{tr("Titles per page")}<select bind:value={view.limit}>{#each [10,25,50,100] as size}<option value={size}>{size}</option>{/each}</select></label>
          <label>{tr("Sort by")}<select bind:value={view.sort}>{#each sortKeys(domain) as key}<option value={key}>{tr(columns[key])}</option>{/each}</select></label>
          <label><input type="checkbox" bind:checked={view.descending}/>{tr("Descending")}</label>
        </div>
        <DisplayControls
          {domain}
          value={{ ...(view.display ?? defaultDisplay(domain)), theme: globalTheme, language: draft.library.language ?? view.display?.language ?? 'en' }}
          interfaceLanguage={globalLanguage}
          onchange={display => updateDomainDisplay(domain, display)}
        />
        <label><input type="checkbox"
          checked={draft.color_impaired_domains?.includes(domain) ?? false}
          onchange={event=>setHighContrast(domain,event.currentTarget.checked)}/>
          {tr(domain === 'tv' ? 'Show high-contrast Calendar labels for TV' : 'Show high-contrast Calendar labels for movies')}</label>
        <small>{tr('Also enhances progress bars, status badges, library summaries and statistics.')}</small>
        {#if domain==='movies'}
          <p class="hint">{tr("Movie certification country is configured under")} <a href={hashFor('metadata')}>{tr("Settings → Metadata")}</a>.</p>
        {/if}
        <form onsubmit={event=>{event.preventDefault();add(domain);}}>
          <label>{tr("Title contains")}<input maxlength="120" bind:value={pending[domain]} /></label>
          <button disabled={view.filters.length>=32 || !pending[domain].trim()}>{tr("Add filter")}</button>
        </form>
        <p>{tr('{count} of 32 saved filters', { count: view.filters.length })}</p>
        <ul>{#each view.filters as filter, index}
          <li>{filter} <button aria-label={tr('Remove filter {filter}', { filter })} onclick={()=>{view.filters.splice(index,1);edit();}}>{tr("Remove")}</button></li>
        {/each}</ul>
      </fieldset>
    {/each}
    {#if pending.tv || pending.movies}<p>{tr("Add or clear the typed filters before saving.")}</p>{/if}
    <button aria-keyshortcuts="Control+s Meta+s" class="primary" disabled={!dirty || !!pending.tv || !!pending.movies} onclick={()=>submit(true)}>{tr("Save UI settings")}</button>
  </fieldset>
{/if}
<style>
  fieldset{min-width:0;max-width:52rem;border:1px solid #cbd5de;background:white;padding:1rem;margin:1rem 0}
  legend{font-weight:650}label{min-width:0}li{margin:.4rem 0}
  .fields,form{display:flex;align-items:end;gap:.75rem;flex-wrap:wrap}
  label{flex:1 1 8rem}form label{flex-basis:14rem}
  .hint{margin:.3rem 0 .6rem;font-size:.9rem;color:var(--muted, #485f72)}
</style>
