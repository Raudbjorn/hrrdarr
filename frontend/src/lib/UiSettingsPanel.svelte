<script lang="ts">
  import { useTranslation } from './i18n';
  import DisplayControls from './DisplayControls.svelte';
  import {columns,sortKeys} from './display';
  import type { UiSettings, MediaDomain } from './api.generated';
  import { certificationCountries, getUiSettings, saveUiSettings, type Result } from './api';
  import { tick, untrack } from 'svelte';

  const tr = useTranslation();

  let { initialSettings, onapply }: { initialSettings: Result<UiSettings>; onapply: (value: UiSettings) => void } = $props();
  const initial = untrack(() => initialSettings);
  const domains: MediaDomain[] = ['tv','movies'];
  let draft = $state(initial.ok ? structuredClone(initial.data) : null);
  let error = $state(initial.ok ? '' : initial.error);
  let saving = $state(false);
  let busy = $state(false), stale = $state(false), dirty = $state(false), notice = $state('');
  let conflict = $state(false);
  let failure = $state<HTMLParagraphElement>();
  let pending = $state({ tv:'', movies:'' });

  function setCalendar(domain: MediaDomain, checked: boolean) {
    if (!draft) return;
    const current = new Set(draft.color_impaired_domains);
    if (checked) current.add(domain);
    else current.delete(domain);
    draft.color_impaired_domains = [...current];
    edit();
  }
  function edit() { dirty = true; notice = ''; }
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
    if (!save && dirty && !window.confirm(tr('Discard unsaved UI settings and reload?'))) return;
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
    <label>{tr("Starting library")}<select bind:value={draft.library.default_domain}><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option></select></label>
    {#each domains as domain}
      {@const view = draft.library[domain]}
      <fieldset>
        <legend>{domain==='tv'?tr('TV series'):tr('Movies')}</legend>
        <div class="fields">
<<<<<<< HEAD
          <label>View<select bind:value={view.layout}><option value="table">Table</option><option value="posters">Posters</option></select></label>
          <label>Titles per page<select bind:value={view.limit}>{#each [10,25,50,100] as size}<option value={size}>{size}</option>{/each}</select></label>
          <label>Sort by<select bind:value={view.sort}>{#each sortKeys(domain) as key}<option value={key}>{columns[key]}</option>{/each}</select></label>
          <label><input type="checkbox" bind:checked={view.descending}/>Descending</label>
=======
          <label>{tr("View")}<select bind:value={view.layout}><option value="table">{tr("Table")}</option><option value="posters">{tr("Posters")}</option></select></label>
          <label>{tr("Titles per page")}<select bind:value={view.limit}>{#each [10,25,50,100] as size}<option value={size}>{size}</option>{/each}</select></label>
          <label>{tr("Sort by")}<select bind:value={view.sort}><option value="title">{tr("Title")}</option><option value="added">{tr("Date added")}</option><option value="year">{tr("Year")}</option></select></label>
          <label><input type="checkbox" bind:checked={view.descending}/>{tr("Descending")}</label>
>>>>>>> origin/ui/696
        </div>
        <DisplayControls {domain} value={view.display} onchange={display=>{view.display=display;edit();}} />
        <label><input type="checkbox"
          checked={draft.color_impaired_domains?.includes(domain) ?? false}
          onchange={event=>setCalendar(domain,event.currentTarget.checked)}/>
          {tr(domain === 'tv' ? 'Show high-contrast Calendar labels for TV' : 'Show high-contrast Calendar labels for movies')}</label>
        {#if domain==='movies'}
          <label>{tr("Movie certification country")}
            <select value={draft.certification_country ?? 'us'}
              onchange={event=>{if(draft){draft.certification_country=event.currentTarget.value;edit();}}}>
              {#each Object.entries(certificationCountries) as [code,name]}<option value={code}>{name}</option>{/each}
            </select>
          </label>
          <p>{tr("Applies to future metadata lookups and refreshes. Existing ratings stay unchanged until refreshed.")}</p>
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
    <button class="primary" disabled={!dirty || !!pending.tv || !!pending.movies} onclick={()=>submit(true)}>{tr("Save UI settings")}</button>
  </fieldset>
{/if}
<style>
  fieldset{min-width:0;max-width:52rem;border:1px solid #cbd5de;background:white;padding:1rem;margin:1rem 0}
  legend{font-weight:650}label{min-width:0}li{margin:.4rem 0}
  .fields,form{display:flex;align-items:end;gap:.75rem;flex-wrap:wrap}
  label{flex:1 1 8rem}form label{flex-basis:14rem}
</style>
