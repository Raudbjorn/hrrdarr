<script lang="ts">
  import type { LibraryPatch, MediaDomain, MinimumAvailability, MonitorNewItems, QualityProfilePage, SeriesType } from './api.generated';
  import { listQualityProfiles } from './api';

  let {domain, count, otherPagesCount = 0, disabled, apply}: {
    domain: MediaDomain; count: number; otherPagesCount?: number; disabled: boolean;
    apply: (patch: LibraryPatch) => Promise<void>;
  } = $props();
  let profiles = $state<QualityProfilePage | null>(null);
  let pending = $state(false), error = $state('');
  let monitored = $state<boolean | ''>('');
  let profile = $state<number | '' | null>('');
  let series = $state<SeriesType | ''>('');
  let future = $state<MonitorNewItems | ''>('');
  let folder = $state<boolean | ''>('');
  let availability = $state<MinimumAvailability | ''>('');
  async function load(offset = 0) {
    if (pending || disabled) return;
    pending = true;
    error = '';
    const page = await listQualityProfiles(domain, offset);
    pending = false;
    if (!page.ok) { error = page.error; return; }
    if (!page.data || page.data.media_type !== domain || page.data.offset !== offset ||
        !Number.isSafeInteger(page.data.limit) || page.data.limit <= 0 ||
        !Number.isSafeInteger(page.data.total) || page.data.total < 0 ||
        !Array.isArray(page.data.items) || page.data.items.length > page.data.limit ||
        page.data.items.some(item => !item || !Number.isSafeInteger(item.id) || item.id <= 0 || typeof item.name !== 'string')) {
      error = 'The catalog did not match this library. Reload before editing.';
      return;
    }
    profiles = page.data;
    profile = '';
  }

  const changes = $derived.by(() => {
    const patch: LibraryPatch = {};
    if (monitored !== '') patch.monitored = monitored;
    if (profile !== '') patch.quality_profile_id = profile;
    if (domain === 'tv') {
      if (series) patch.series_type = series;
      if (future) patch.monitor_new_items = future;
      if (folder !== '') patch.season_folder = folder;
    } else if (availability) patch.minimum_availability = availability;
    return patch;
  });
  const ready = $derived(!pending && !disabled && !error && Object.keys(changes).length > 0);
  async function save() {
    if (ready) await apply(changes);
  }
</script>

<details>
  <summary>Edit selected titles</summary>
  <fieldset disabled={disabled || pending}>
    <legend>{domain === 'tv' ? 'TV series' : 'Movies'} · {count} selected{otherPagesCount ? ` (${otherPagesCount} on other pages)` : ''}</legend>
    <p>Only changed fields apply. Selection persists across library pages; changing the selection resets this form.</p>
    <label>Monitoring<select bind:value={monitored}>
      <option value="">Keep current</option><option value={true}>Monitored</option><option value={false}>Unmonitored</option>
    </select></label>
    {#if domain === 'tv'}
      <label>Series type<select bind:value={series}>
        <option value="">Keep current</option><option value="standard">Standard</option>
        <option value="daily">Daily</option><option value="anime">Anime</option>
      </select></label>
      <label>New seasons<select bind:value={future}>
        <option value="">Keep current</option><option value="all">Monitor all</option><option value="none">Monitor none</option>
      </select></label>
      <label>Season folders<select aria-describedby="bulk-season-help" bind:value={folder}>
        <option value="">Keep current</option><option value={true}>Use folders</option><option value={false}>Do not use folders</option>
      </select></label>
    <small id="bulk-season-help">Season folders apply to Rename with a saved folder format. Automatic imports use the series folder.</small>
    {:else}
      <label>Minimum availability<select bind:value={availability}>
        <option value="">Keep current</option><option value="tba">To be announced</option>
        <option value="announced">Announced</option><option value="in_cinemas">In cinemas</option>
        <option value="released">Released</option>
      </select></label>
    {/if}
    {#if pending}<p role="status">Loading profiles…</p>{/if}
    {#if error}<p role="alert">{error}</p>{/if}
    {#if !profiles || error}
      <button onclick={() => load()}>Load profiles</button>
    {:else}
      <label>Quality profile<select bind:value={profile}>
        <option value="">Keep current</option><option value={null}>Clear profile</option>
        {#each profiles.items as item}<option value={item.id}>{item.name}</option>{/each}
      </select></label>
      {#if profiles.total > profiles.limit}
        <p>Changing profile pages resets the profile choice.</p>
        <button disabled={!profiles.offset} onclick={() => profiles && load(profiles.offset - profiles.limit)}>Previous profiles</button>
        <button disabled={profiles.offset + profiles.limit >= profiles.total} onclick={() => profiles && load(profiles.offset + profiles.limit)}>Next profiles</button>
      {/if}
    {/if}
    <button class="primary" disabled={!ready} onclick={save}>Save selected titles</button>
  </fieldset>
</details>

<style>
  details { width:100%; min-width:0; }
  summary { cursor:pointer; font-weight:600; }
  fieldset { display:grid; gap:.6rem; min-width:0; margin:.5rem 0; border:1px solid #cbd5de; }
  label,select { min-width:0; width:100%; }
</style>
