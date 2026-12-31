<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount } from 'svelte';
  import { listQualityProfiles, listTags } from './api';
  import type { LookupResult, MediaDomain, QualityProfileSummary, Tag, UnmappedFolder } from './api.generated';
  import { monitoringOptions, type ImportChoices } from './import-choices';
  import { AVAILABILITIES, SERIES_TYPES } from './import-list-draft';
  import { chooseProfile } from './setup-draft';

  const tr = useTranslation();

  type ReviewRow = { key: string; folder: UnmappedFolder; choice: LookupResult | null; settings: ImportChoices };
  let { domain, rows, duplicates, preferred, onchange }: {
    domain: MediaDomain; rows: ReviewRow[]; duplicates: ReadonlySet<string>; preferred?: number;
    onchange: (keys: readonly string[], change: Partial<ImportChoices>) => void;
  } = $props();

  let profiles = $state<QualityProfileSummary[] | null>(null), profileError = $state('');
  let tags = $state<Tag[] | null>(null), tagError = $state('');
  let unselected = $state<string[]>([]);
  // Only what a person sets here is applied; an absent field keeps each row's own choice.
  let shared = $state<Partial<ImportChoices>>({});
  let alive = true;
  const selected = $derived(rows.filter(row => !unselected.includes(row.key)).map(row => row.key));
  const unassigned = $derived(rows.filter(row => row.settings.profile === null).length);

  async function loadProfiles() {
    profileError = '';
    const found: QualityProfileSummary[] = [];
    // The list is paged; an empty page ends it even if profiles are removed meanwhile.
    for (;;) {
      const result = await listQualityProfiles(domain, found.length);
      if (!alive) return;
      if (!result.ok) { profileError = result.error; return; }
      found.push(...result.data.items);
      if (!result.data.items.length || found.length >= result.data.total) break;
    }
    profiles = found;
    const open = rows.filter(row => row.settings.profile === undefined).map(row => row.key);
    if (open.length) onchange(open, { profile: chooseProfile(found, preferred) });
  }
  async function loadTags() {
    tagError = '';
    const result = await listTags(domain);
    if (!alive) return;
    if (result.ok) tags = result.data; else tagError = result.error;
  }
  onMount(() => { void loadProfiles(); void loadTags(); return () => { alive = false; }; });

  function select(key: string, on: boolean) {
    unselected = on ? unselected.filter(item => item !== key) : [...unselected, key];
  }
  function setShared<K extends keyof ImportChoices>(field: K, value: ImportChoices[K] | undefined) {
    const { [field]: _, ...rest } = shared;
    shared = value === undefined ? rest : { ...rest, [field]: value } as Partial<ImportChoices>;
  }
  /** Unticking the last tag means "keep each choice" again, not "remove every tag". */
  const setSharedTags = (ids: number[]) => setShared('tags', ids.length ? ids : undefined);
  function applyShared() {
    onchange(selected, $state.snapshot(shared));
    shared = {};
  }
</script>

<!-- `keep` adds the "Keep each choice" option of the bulk form. -->
{#snippet picker(label: string, options: readonly { value: unknown; label: string }[], value: unknown, keep: boolean, set: (value: any) => void)}
  <select aria-label={label} bind:value={() => value, set}>
    {#if keep}<option value={undefined}>{tr("Keep each choice")}</option>{/if}
    {#each options as option}<option value={option.value}>{option.label}</option>{/each}
  </select>
{/snippet}
{#snippet tagPicker(label: string, ids: number[] | undefined, set: (ids: number[]) => void)}
  {#if tags?.length}
    <details><summary>{ids === undefined ? tr('Keep each choice') : ids.length ? tags.filter(tag => ids.includes(tag.id)).map(tag => tag.label).join(', ') : tr('No tags')}</summary>
      <fieldset><legend>{label}</legend>
        {#each tags as tag (tag.id)}
          <label class="check"><input type="checkbox" checked={ids?.includes(tag.id) ?? false}
            onchange={event => set(event.currentTarget.checked ? [...(ids ?? []), tag.id] : (ids ?? []).filter(id => id !== tag.id))} />{tag.label}</label>
        {/each}
      </fieldset>
    </details>
  {:else}<small>{tags ? tr('No tags exist') : tr('Not available')}</small>{/if}
{/snippet}
{#snippet choices(suffix: string, value: Partial<ImportChoices>, keep: boolean, set: <K extends keyof ImportChoices>(field: K, value: ImportChoices[K]) => void)}
  <td>{#if profiles}{@render picker(`Quality profile ${suffix}`, [{ value: null, label: 'Unassigned' }, ...profiles.map(p => ({ value: p.id, label: p.name }))], value.profile, keep, v => set('profile', v))}{:else}<small>{tr("Not read")}</small>{/if}</td>
  <td>{@render picker(`Monitoring ${suffix}`, monitoringOptions(domain), value.monitoring, keep, v => set('monitoring', v))}</td>
  {#if domain === 'tv'}
    <td>{@render picker(`Series type ${suffix}`, SERIES_TYPES, value.seriesType, keep, v => set('seriesType', v))}</td>
    <td>{@render picker(`Season folders ${suffix}`, [{ value: true, label: 'Use folders' }, { value: false, label: 'No folders' }], value.seasonFolder, keep, v => set('seasonFolder', v))}</td>
  {:else}
    <td>{@render picker(`Minimum availability ${suffix}`, AVAILABILITIES, value.availability, keep, v => set('availability', v))}</td>
  {/if}
  <td>{@render tagPicker(`Tags ${suffix}`, value.tags, ids => set('tags', ids))}</td>
{/snippet}

{#if profileError}<p role="alert" class="error">{tr("Quality profiles could not be read.")} {profileError}</p><button type="button" onclick={loadProfiles}>{tr("Retry profiles")}</button>
{:else if !profiles}<p role="status">{tr("Reading quality profiles…")}</p>{/if}
{#if tagError}<p role="alert" class="error">{tr("Tags could not be read.")} {tagError}</p><button type="button" onclick={loadTags}>{tr("Retry tags")}</button>{/if}
{#if domain === 'tv'}<p>{tr("Files named by air date, such as talk shows, are only recognized when the series type is Daily.")}</p>{/if}
<div class="scroll">
  <table>
    <thead><tr>
      <th scope="col"><input type="checkbox" aria-label={tr("Select all folders")} checked={selected.length === rows.length} indeterminate={selected.length > 0 && selected.length < rows.length}
        onchange={event => unselected = event.currentTarget.checked ? [] : rows.map(row => row.key)} /></th>
      <th scope="col">{tr("Folder and title")}</th><th scope="col">{tr("Quality profile")}</th><th scope="col">{tr("Monitoring")}</th>
      {#if domain === 'tv'}<th scope="col">{tr("Series type")}</th><th scope="col">{tr("Season folders")}</th>{:else}<th scope="col">{tr("Minimum availability")}</th>{/if}
      <th scope="col">{tr("Tags")}</th>
    </tr></thead>
    <tbody>
      <tr class="shared">
        <td></td>
        <th scope="row">Selected folders ({selected.length})
          <button type="button" disabled={!selected.length || !Object.keys(shared).length} onclick={applyShared}>{tr("Apply to selected")}</button></th>
        {@render choices('for selected folders', shared, true, (field, value) => field === 'tags' ? setSharedTags(value as number[]) : setShared(field, value))}
      </tr>
      {#each rows as row (row.key)}
        <tr>
          <td><input type="checkbox" aria-label={tr('Select {0}', { 0: row.folder.name })} checked={!unselected.includes(row.key)} onchange={event => select(row.key, event.currentTarget.checked)} /></td>
          <th scope="row">{row.folder.path}<br /><span class="match">{row.choice!.title} {row.choice!.year ?? ''} <small>{domain === 'tv' ? 'TVDB' : 'TMDB'} {row.choice!.external_id}</small></span>
            {#if duplicates.has(row.key)}<p role="alert" class="error">{tr("Another selected folder matches the same title. Only the first will be created; this one will fail as a duplicate.")}</p>{/if}</th>
          {@render choices(`for ${row.folder.name}`, row.settings, false, (field, value) => onchange([row.key], { [field]: value }))}
        </tr>
      {/each}
    </tbody>
  </table>
</div>
{#if unassigned}<p role="note">{unassigned === 1 ? '1 title has' : `${unassigned} titles have`} {tr("no quality profile. Every release for a title without one is rejected.")}</p>{/if}

<style>
  .scroll{overflow-x:auto}
  table{border-collapse:collapse;width:100%;margin-top:.5rem}
  th,td{padding:.6rem;border-bottom:1px solid #dce3e9;text-align:left;vertical-align:top}
  tbody th{font-weight:600;min-width:14rem;overflow-wrap:anywhere}
  .match{font-weight:400}
  .shared{background:var(--surface-muted, transparent)}
  select{min-width:9rem;width:100%}
  input[type=checkbox]{width:auto}
  fieldset{margin:.4rem 0;min-width:9rem}
  .check{display:flex;gap:.5rem;align-items:center}
</style>
