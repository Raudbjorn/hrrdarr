<script lang="ts">
  import { onMount } from 'svelte';
  import { listLibrary, tvMetadataSource } from './api';
  import type { LibraryPage, TvMetadataSource } from './api.generated';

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
  const saved = $derived(source?.series_id === null ? source.default_language : source?.override_language ?? 'inherit');

  async function load(save = false) {
    busy = true;
    error = notice = '';
    const result = await tvMetadataSource(selected, save && source ? { revision: source.revision, language } : undefined);
    busy = false;
    if (!result.ok || result.data.series_id !== selected) {
      source = null;
      error = result.ok ? 'Unexpected TV settings response.' : result.error;
      return;
    }
    source = result.data;
    language = source.series_id === null ? source.default_language : source.override_language ?? 'inherit';
    if (save) notice = 'Language saved. Changes apply on the next lookup or refresh.';
  }

  async function search(offset = 0) {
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

<section aria-label="TV metadata source">
  <h1>TV metadata source</h1>
  <h2>TV metadata language</h2>
  <p>Choose a default for TV searches and refreshes. Individual series can use another language. This leaves the original language and media files unchanged.</p>
  <fieldset disabled={busy}>
    <legend>Find a series</legend>
    <form onsubmit={event => { event.preventDefault(); term = draft.trim(); void search(); }}>
      <label>Series title <input type="search" maxlength="128" bind:value={draft} /></label>
      <button>Search series</button>
    </form>
    {#if searchError}<p role="alert">{searchError}</p>
    {:else if series}
      {#if !series.items.length}<p>No matching series.</p>
      {:else}
        <button disabled={!series.offset} onclick={() => search(Math.max(0, series!.offset - series!.limit))}>Previous</button>
        {series.offset + 1}–{series.offset + series.items.length} of {series.total}
        <button disabled={series.offset + series.items.length >= series.total} onclick={() => search(series!.offset + series!.limit)}>Next</button>
      {/if}
    {/if}
    <label>Apply to
      <select bind:value={selected} onchange={() => queueMicrotask(() => load())}>
        <option value={null}>TV default</option>
        {#each series?.items ?? [] as item (item.id)}
          <option value={item.id}>{item.title} {item.year ?? ''} (#{item.id})</option>
        {/each}
      </select>
    </label>
  </fieldset>
  {#if busy}<p role="status">Updating TV settings…</p>{/if}
  {#if error}<p role="alert">{error}</p>{/if}
  {#if source && source.series_id === selected}
    <p>Source: {source.source}. Current language: {source.languages.find(item => item.code === source?.effective_language)?.name ?? source.effective_language}.</p>
    <label>Metadata language
      <select bind:value={language} disabled={busy}>
        {#if selected !== null}<option value="inherit">Use TV default ({source.default_language})</option>{/if}
        {#each source.languages as item (item.code)}<option value={item.code}>{item.name}</option>{/each}
      </select>
    </label>
    <button disabled={busy || language === saved} onclick={() => load(true)}>Save language</button>
  {/if}
  <button disabled={busy} onclick={() => load()}>Reload settings</button>
  {#if notice}<p role="status">{notice}</p>{/if}
</section>

<style>
  fieldset { min-width: 0; margin-block: 1rem; }
  form, label { display: flex; gap: .5rem; flex-wrap: wrap; align-items: center; margin-block: .5rem; }
  select, input { max-width: 100%; }
</style>
