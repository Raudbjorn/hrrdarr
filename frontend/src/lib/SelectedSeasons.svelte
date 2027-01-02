<script lang="ts">
  import { useTranslation } from './i18n';
  import type { LibraryItem, LibraryUpdate } from './api.generated';
  import { selectedSeriesSeasons } from './api';
  import type { SeasonChoices } from './SeasonEditor.svelte';
  import { LIBRARY_SEASON_CHUNK_SIZE, chunkArray } from './bulk-runner';

  const tr = useTranslation();

  let { owners, disabled, apply }: {
    owners: LibraryItem[];
    disabled: boolean;
    apply: (items: LibraryUpdate[]) => Promise<boolean>;
  } = $props();

  let series = $state.raw<LibraryItem[]>([]);
  let choices = $state<Record<number, SeasonChoices>>({});
  let pending = $state(false);
  let loadProgress = $state('');
  let error = $state('');
  let page = $state(0);
  let loadEpoch = 0;

  const pageCount = $derived(Math.max(1, Math.ceil(series.length / LIBRARY_SEASON_CHUNK_SIZE)));
  const activePage = $derived(Math.min(page, pageCount - 1));
  const visibleSeries = $derived(
    series.slice(activePage * LIBRARY_SEASON_CHUNK_SIZE, (activePage + 1) * LIBRARY_SEASON_CHUNK_SIZE),
  );

  function matchesSelection(items: LibraryItem[], expectedOwners: LibraryItem[]) {
    return Array.isArray(items) && items.length === expectedOwners.length && expectedOwners.every(owner =>
      owner.media_type === 'tv' && items.some(item => item?.media_type === 'tv' && item.id === owner.id &&
        item.tvdb_id === owner.tvdb_id && item.path === owner.path && item.title === owner.title &&
        typeof item.monitored === 'boolean' && /^[0-9a-f]{64}$/.test(item.season_revision ?? '') &&
        Array.isArray(item.seasons) && item.seasons.length <= 1000 &&
        item.seasons.every(s => s && Number.isSafeInteger(s.number) && s.number >= 0 && typeof s.monitored === 'boolean') &&
        new Set(item.seasons.map(s => s.number)).size === item.seasons.length));
  }

  async function load() {
    if (pending || disabled) return;
    const token = ++loadEpoch;
    pending = true;
    error = '';
    loadProgress = '';
    page = 0;
    const chunks = chunkArray(owners, LIBRARY_SEASON_CHUNK_SIZE);
    const collected: LibraryItem[] = [];
    for (let i = 0; i < chunks.length; i++) {
      const chunk = chunks[i];
      if (chunks.length > 1) {
        loadProgress = `Loading seasons batch ${i + 1} of ${chunks.length} (${collected.length} of ${owners.length} series)…`;
      }
      const result = await selectedSeriesSeasons(chunk.map(item => item.id));
      if (token !== loadEpoch) return;
      if (!result.ok) {
        pending = false;
        loadProgress = '';
        error = result.error;
        return;
      }
      if (result.data?.total !== chunk.length || result.data.offset !== 0 || !matchesSelection(result.data.items, chunk)) {
        pending = false;
        loadProgress = '';
        error = 'The returned seasons did not match the selected series. Refresh the library and review the selection.';
        return;
      }
      collected.push(...result.data.items);
    }
    pending = false;
    loadProgress = '';
    series = collected;
    choices = Object.fromEntries(series.map(item => [item.id, {}]));
  }

  const updates = $derived.by(() => series.flatMap(item => {
    const seasons = (item.seasons ?? []).flatMap(season => {
      const choice = choices[item.id]?.[season.number];
      const monitored = choice === 'monitor';
      return choice && monitored !== season.monitored ? [{ number: season.number, monitored }] : [];
    });
    return seasons.length ? [{ id: item.id, expected_season_revision: item.season_revision, patch: { seasons } }] : [];
  }));
  const ready = $derived(!disabled && !pending && !error && updates.length > 0);
  async function save() {
    if (!ready) return;
    if (!await apply(updates)) error = 'Reload seasons and review the current monitoring before saving again.';
  }
</script>

<details>
  <summary>{tr("Edit seasons for selection")}</summary>
  <fieldset disabled={disabled || pending}>
    <legend>{tr("Selected series seasons")}</legend>
    <p>{tr("Changing a season updates all its episodes. Other seasons keep individual choices. Series monitoring stays as shown.")}</p>
    {#if owners.length > LIBRARY_SEASON_CHUNK_SIZE}
      <p>{tr('Loads and saves in batches of up to {0} series.', { 0: String(LIBRARY_SEASON_CHUNK_SIZE) })}</p>
    {/if}
    {#if pending}<p role="status">{loadProgress || tr("Loading seasons…")}</p>{/if}
    {#if error}<p role="alert">{tr(error)}</p>{/if}
    {#if !series.length}
      <button onclick={load}>{tr("Load seasons")}</button>
    {:else}
      <p>{tr("Reloading or changing the selection clears these choices.")}</p>
      <button onclick={load}>{tr("Reload seasons")}</button>
      {#each visibleSeries as item (item.id)}
        <fieldset disabled={!!error}>
          <legend>{item.title} · #{item.id}</legend>
          <small>{item.monitored ? 'Series monitored' : 'Series unmonitored'}</small>
          {#each item.seasons ?? [] as season (season.number)}
            <label>{season.number === 0 ? tr('Specials') : 'Season ' + season.number}
              <select value={choices[item.id]?.[season.number] ?? ''}
                onchange={event => { choices[item.id][season.number] = event.currentTarget.value as SeasonChoices[number]; }}>
                <option value="">{tr("Keep")} {season.monitored ? 'monitored' : 'unmonitored'}</option>
                <option value="monitor">{tr("Monitor")}</option>
                <option value="unmonitor">{tr("Unmonitor")}</option>
              </select>
            </label>
          {:else}
            <p>{tr("No seasons available.")}</p>
          {/each}
        </fieldset>
      {/each}
      {#if pageCount > 1}
        <div class="pager">
          <button type="button" disabled={activePage === 0} onclick={() => { page = Math.max(0, activePage - 1); }}>{tr('Previous series')}</button>
          <span>{tr('Page')} {activePage + 1} {tr('of')} {pageCount} ({series.length} {tr('series')})</span>
          <button type="button" disabled={activePage + 1 >= pageCount} onclick={() => { page = Math.min(pageCount - 1, activePage + 1); }}>{tr('Next series')}</button>
        </div>
      {/if}
      <button aria-keyshortcuts="Control+s Meta+s" class="primary" disabled={!ready} onclick={save}>{tr("Save selected seasons")}</button>
    {/if}
  </fieldset>
</details>

<style>
  details { width: 100%; min-width: 0; }
  summary { cursor: pointer; font-weight: 600; }
  fieldset { min-width: 0; margin: 0.5rem 0; border: 1px solid #cbd5de; }
  legend { max-width: 100%; overflow-wrap: anywhere; font-weight: 600; }
  label { margin: 0.5rem 0; }
  .pager { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; margin-block: 0.5rem; }
</style>
