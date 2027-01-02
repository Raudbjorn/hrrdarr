<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { onMount } from 'svelte';
  import { listLibrary, tvFolderPreview, tvMetadataSource } from './api';
  import type { LibraryPage, TvFolderPreview, TvMetadataSource } from './api.generated';

  const tr = useTranslation();

  let source = $state<TvMetadataSource | null>(null);
  let selected = $state<number | null>(null);
  let language = $state('');
  let busy = $state(false);
  let error = $state('');
  let notice = $state('');
  let series = $state<LibraryPage | null>(null);
  let draft = $state('');
  let term = $state('');
  let searchError = $state('');
  let stale = $state(false);
  let preview = $state<TvFolderPreview | null>(null);
  let previewBusy = $state(false);
  let previewError = $state('');
  let previewGeneration = 0;
  const saved = $derived(source?.series_id === null ? source.default_language : source?.override_language ?? 'inherit');
  const dirty = $derived(!!source && language !== saved);
  const effective = $derived(language === 'inherit' ? source?.default_language : language);

  async function discardChanges() {
    return !dirty || await confirmAction('Discard the unsaved TV language choice?');
  }

  function clearPreview() {
    ++previewGeneration;
    preview = null;
    previewError = '';
    previewBusy = false;
  }

  async function previewFolder() {
    if (busy || stale || previewBusy || !source || selected === null || source.series_id !== selected) return;
    clearPreview();
    const generation = previewGeneration;
    previewBusy = true;
    const result = await tvFolderPreview(selected, { revision: source.revision, language });
    // A second selection can return to the first value while the original read is pending.
    if (generation !== previewGeneration) return;
    previewBusy = false;
    if (!result.ok) {
      stale = result.status === 409;
      previewError = result.error;
      return;
    }
    if (result.data.series_id !== selected || result.data.revision !== source.revision || result.data.language !== effective) {
      previewError = 'Unexpected TV folder preview. Reload settings and try again.';
      return;
    }
    preview = result.data;
  }

  async function load(save = false) {
    clearPreview();
    busy = true;
    error = notice = '';
    const result = await tvMetadataSource(selected, save && source ? { revision: source.revision, language } : undefined);
    busy = false;
    if (!result.ok || result.data.series_id !== selected) {
      if (!save) source = null;
      stale = save && (result.ok || !result.status || result.status >= 500 || result.status === 409);
      error = result.ok ? 'Unexpected TV settings response.' : result.error;
      return;
    }
    stale = false;
    source = result.data;
    language = source.series_id === null ? source.default_language : source.override_language ?? 'inherit';
    if (save) notice = 'Language preference saved. SkyHook may return English.';
  }

  async function changeSeries() {
    if (source && !await discardChanges()) {
      selected = source.series_id;
      return;
    }
    void load();
  }

  async function search(offset = 0, query = term) {
    if (selected !== null && !await discardChanges()) return;
    term = query;
    clearPreview();
    busy = true;
    searchError = '';
    const result = await listLibrary('tv', offset, { q: term, limit: 25 });
    series = result.ok ? result.data : null;
    if (!result.ok) searchError = result.error;
    if (selected !== null) {
      selected = null;
      await load();
    }
    busy = false;
  }

  onMount(() => { void load().then(() => search()); });
</script>

<svelte:window onbeforeunload={event => { if (dirty) { event.preventDefault(); event.returnValue = ''; } }} />
<section aria-label={tr("TV metadata source")}>
  <h1>{tr("TV metadata source")}</h1>
  <h2>{tr("TV metadata language")}</h2>
  <p>{tr("SkyHook may offer English only. If it rejects your preferred language, searches and refreshes retry in English. Your preference, the original language and media files stay unchanged.")}</p>
  <fieldset disabled={busy}>
    <legend>{tr("Find a series")}</legend>
    <form onsubmit={event => { event.preventDefault(); void search(0, draft.trim()); }}>
      <label>{tr("Series title")} <input type="search" maxlength="128" bind:value={draft} /></label>
      <button>{tr("Search series")}</button>
    </form>
    {#if searchError}<p role="alert">{searchError}</p>
    {:else if series}
      {#if !series.items.length}<p>{tr("No matching series.")}</p>
      {:else}
        <button disabled={!series.offset} onclick={() => search(Math.max(0, series!.offset - series!.limit))}>{tr("Previous")}</button>
        {series.offset + 1}–{series.offset + series.items.length} of {series.total}
        <button disabled={series.offset + series.items.length >= series.total} onclick={() => search(series!.offset + series!.limit)}>{tr("Next")}</button>
      {/if}
    {/if}
    <label>{tr("Apply to")}
      <select bind:value={selected} onchange={() => queueMicrotask(changeSeries)}>
        <option value={null}>TV default</option>
        {#each series?.items ?? [] as item (item.id)}
          <option value={item.id}>{item.title} {item.year ?? ''} (#{item.id})</option>
        {/each}
      </select>
    </label>
  </fieldset>
  {#if busy}<p role="status">{tr("Updating TV settings…")}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if source && source.series_id === selected}
    <p>{tr("Source:")} {source.source}{tr(". Preferred language:")} {source.languages.find(item => item.code === source?.effective_language)?.name ?? source.effective_language}.</p>
    <label>{tr("Metadata language")}
      <select bind:value={language} disabled={busy || stale} onchange={() => { clearPreview(); notice = ''; }}>
        {#if selected !== null}<option value="inherit">Use TV default ({source.default_language})</option>{/if}
        {#each source.languages as item (item.code)}<option value={item.code}>{item.name}</option>{/each}
      </select>
    </label>
    <button aria-keyshortcuts="Control+s Meta+s" disabled={busy || stale || !dirty} onclick={() => load(true)}>{tr("Save language")}</button>
  {/if}
  <button disabled={busy} onclick={async () => { if (await discardChanges()) void load(); }}>{tr("Reload settings")}</button>
  {#if stale}<p>{tr("Reload settings before saving or previewing again.")}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if source && source.series_id === selected}
    <h2>{tr("Series folder preview")}</h2>
    {#if selected === null}
      <p>{tr("Choose a series above to preview its folder name in another language.")}</p>
    {:else}
      <p>{tr("Use the selected language and your saved TV naming format. This preview leaves your library and settings unchanged.")}</p>
      <button disabled={busy || previewBusy || stale} onclick={previewFolder}>{tr("Preview series folder")}</button>
      {#if previewBusy}<p role="status">{tr("Looking up the translated title…")}</p>{/if}
      {#if previewError}<p role="alert">{previewError}</p>{/if}
      {#if preview}
        <div role="status" class="preview">
          <p>{tr("Title (requested")} {preview.language}) <bdi>{preview.title}</bdi></p>
          {#if preview.folder}
            <p>{tr("Folder")} <code><bdi>{preview.folder}</bdi></code></p>
          {:else}
            <p>{tr("Set a series folder format in")} <a href="#/settings/naming">{tr("Naming")}</a> {tr("to preview the folder name.")}</p>
          {/if}
        </div>
      {/if}
    {/if}
  {/if}
</section>

<style>
  fieldset { min-width: 0; margin-block: 1rem; }
  form, label { display: flex; gap: .5rem; flex-wrap: wrap; align-items: center; margin-block: .5rem; }
  select, input { max-width: 100%; }
  .preview { overflow-wrap: anywhere; }
  .preview code { white-space: pre-wrap; }
</style>
