<script lang="ts">
  import { useTranslation } from './i18n';
  import type { LibraryItem, LibraryUpdate } from './api.generated';
  import { selectedSeriesSeasons } from './api';
  import type { SeasonChoices } from './SeasonEditor.svelte';

  const tr = useTranslation();

  let { owners, disabled, apply }: {
    owners: LibraryItem[];
    disabled: boolean;
    apply: (items: LibraryUpdate[]) => Promise<boolean>;
  } = $props();

  let series = $state.raw<LibraryItem[]>([]);
  let choices = $state<Record<number, SeasonChoices>>({});
  let pending = $state(false);
  let error = $state('');

  function matchesSelection(items: LibraryItem[]) {
    return Array.isArray(items) && items.length === owners.length && owners.every(owner =>
      owner.media_type === 'tv' && items.some(item => item?.media_type === 'tv' && item.id === owner.id &&
        item.tvdb_id === owner.tvdb_id && item.path === owner.path && item.title === owner.title &&
        typeof item.monitored === 'boolean' && /^[0-9a-f]{64}$/.test(item.season_revision ?? '') &&
        Array.isArray(item.seasons) && item.seasons.length <= 1000 &&
        item.seasons.every(s => s && Number.isSafeInteger(s.number) && s.number >= 0 && typeof s.monitored === 'boolean') &&
        new Set(item.seasons.map(s => s.number)).size === item.seasons.length));
  }

  async function load() {
    if (pending || disabled) return;
    pending = true;
    error = '';
    const result = await selectedSeriesSeasons(owners.map(item => item.id));
    pending = false;
    if (!result.ok) { error = result.error; return; }
    if (result.data?.total !== owners.length || result.data.offset !== 0 || !matchesSelection(result.data.items)) {
      error = 'The returned seasons did not match the selected series. Refresh the library and review the selection.';
      return;
    }
    series = result.data.items;
    choices = Object.fromEntries(series.map(item => [item.id, {}]));
  }

  const updates = $derived.by(() => series.flatMap(item => {
    const seasons = (item.seasons ?? []).flatMap(season => {
      const choice = choices[item.id][season.number];
      const monitored = choice === 'monitor';
      return choice && monitored !== season.monitored ? [{ number: season.number, monitored }] : [];
    });
    return seasons.length ? [{id: item.id, expected_season_revision: item.season_revision, patch: {seasons}}] : [];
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
    {#if pending}<p role="status">{tr("Loading seasons…")}</p>{/if}
    {#if error}<p role="alert">{tr(error)}</p>{/if}
    {#if !series.length}
      <button onclick={load}>{tr("Load seasons")}</button>
    {:else}
      <p>{tr("Reloading or changing the selection clears these choices.")}</p>
      <button onclick={load}>{tr("Reload seasons")}</button>
      {#each series as item (item.id)}
        <fieldset disabled={!!error}>
          <legend>{item.title} · #{item.id}</legend>
          <small>{item.monitored ? 'Series monitored' : 'Series unmonitored'}</small>
          {#each item.seasons ?? [] as season (season.number)}
            <label>{season.number === 0 ? tr('Specials') : 'Season ' + season.number}
              <select value={choices[item.id][season.number] ?? ''}
                onchange={event => choices[item.id][season.number] = event.currentTarget.value as SeasonChoices[number]}>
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
      <button class="primary" disabled={!ready} onclick={save}>{tr("Save selected seasons")}</button>
    {/if}
  </fieldset>
</details>

<style>
  details { width:100%; min-width:0; }
  summary { cursor:pointer; font-weight:600; }
  fieldset { min-width:0; margin:.5rem 0; border:1px solid #cbd5de; }
  legend { max-width:100%; overflow-wrap:anywhere; font-weight:600; }
  label { margin:.5rem 0; }
</style>
