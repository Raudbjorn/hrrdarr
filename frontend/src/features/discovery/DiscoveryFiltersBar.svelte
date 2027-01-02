<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import {
    AVAILABILITY_LABELS,
    MAX_SAVED_DISCOVERY_FILTERS,
    emptyDiscoveryFilter,
    hasDiscoveryFilter,
    loadSavedDiscoveryFilters,
    saveSavedDiscoveryFilters,
    validateDiscoveryFilterDraft,
    type DiscoveryCustomFilter,
  } from '../../lib/discovery-view';

  const tr = useTranslation();

  let {
    activeFilter,
    disabled = false,
    onapply,
  }: {
    activeFilter: DiscoveryCustomFilter;
    disabled?: boolean;
    onapply: (next: DiscoveryCustomFilter) => void;
  } = $props();

  let savedFilters = $state<DiscoveryCustomFilter[]>(loadSavedDiscoveryFilters());
  let selectedId = $state('');
  let builderOpen = $state(false);
  let builderForm = $state<HTMLFormElement>();
  let draft = $state<DiscoveryCustomFilter>(emptyDiscoveryFilter());
  let draftError = $state('');

  const quickPresets: { id: string; label: string; filter: DiscoveryCustomFilter }[] = [
    { id: 'all', label: 'All suggestions', filter: emptyDiscoveryFilter() },
    { id: 'in_cinemas', label: 'In cinemas', filter: { ...emptyDiscoveryFilter(), id: 'preset-cinemas', name: 'In cinemas', status: 'in_cinemas' } },
    { id: 'released', label: 'Released', filter: { ...emptyDiscoveryFilter(), id: 'preset-released', name: 'Released', status: 'released' } },
    { id: 'high_rated', label: 'Rated 7.0+', filter: { ...emptyDiscoveryFilter(), id: 'preset-rated', name: 'Rated 7.0+', minRating: 7 } },
    { id: 'feature_length', label: '90+ min', filter: { ...emptyDiscoveryFilter(), id: 'preset-runtime', name: '90+ min', minRuntime: 90 } },
  ];

  function openBuilder() {
    draft = { ...activeFilter };
    draftError = '';
    builderOpen = true;
  }

  function applyDraft(saveNamed: boolean) {
    draftError = '';
    const validationError = validateDiscoveryFilterDraft(draft);
    if (validationError) {
      draftError = tr(validationError);
      return;
    }
    if (builderForm && !builderForm.checkValidity()) {
      builderForm.reportValidity();
      draftError = tr('Check that all numeric filter values are within their allowed ranges.');
      return;
    }
    if (saveNamed) {
      const name = draft.name.trim();
      if (!name) {
        draftError = tr('Enter a filter name before saving.');
        return;
      }
      const id = draft.id && !draft.id.startsWith('preset-') ? draft.id : `custom-${Date.now()}`;
      const replacing = savedFilters.some(f => f.id === id);
      if (!replacing && savedFilters.length >= MAX_SAVED_DISCOVERY_FILTERS) {
        draftError = tr('At most {0} custom filters can be saved. Delete an existing filter first.', {
          0: String(MAX_SAVED_DISCOVERY_FILTERS),
        });
        return;
      }
      const record: DiscoveryCustomFilter = { ...draft, id, name };
      savedFilters = [...savedFilters.filter(f => f.id !== id), record].sort((a, b) => a.name.localeCompare(b.name));
      saveSavedDiscoveryFilters(savedFilters);
      selectedId = id;
      builderOpen = false;
      onapply(record);
      return;
    }
    selectedId = '';
    builderOpen = false;
    onapply({ ...draft, id: '', name: draft.name.trim() || tr('Custom filter') });
  }

  function removeSaved(id: string) {
    savedFilters = savedFilters.filter(f => f.id !== id);
    saveSavedDiscoveryFilters(savedFilters);
    if (selectedId === id) {
      selectedId = '';
      onapply(emptyDiscoveryFilter());
    }
  }

  function numberOrNull(raw: string): number | null {
    if (!raw.trim()) return null;
    const n = Number(raw);
    return Number.isFinite(n) ? n : null;
  }

  const active = $derived(hasDiscoveryFilter(activeFilter));
</script>

<section class="discover-filters" aria-label={tr('Discovery filters')}>
  <div class="filter-bar">
    <div class="presets" role="group" aria-label={tr('Quick discovery filters')}>
      {#each quickPresets as preset (preset.id)}
        {@const pressed =
          (preset.id === 'all' && !active) ||
          (preset.id !== 'all' && activeFilter.id === preset.filter.id)}
        <button
          type="button"
          disabled={disabled}
          aria-pressed={pressed}
          onclick={() => {
            selectedId = '';
            onapply({ ...preset.filter });
          }}
        >
          {tr(preset.label)}
        </button>
      {/each}
    </div>

    {#if savedFilters.length}
      <label class="saved-select">
        {tr('Custom filter')}
        <select
          value={selectedId}
          disabled={disabled}
          onchange={event => {
            const id = event.currentTarget.value;
            selectedId = id;
            const found = savedFilters.find(item => item.id === id);
            onapply(found ? { ...found } : emptyDiscoveryFilter());
          }}
        >
          <option value="">{tr('None')}</option>
          {#each savedFilters as item (item.id)}
            <option value={item.id}>{item.name}</option>
          {/each}
        </select>
      </label>
      {#if selectedId}
        <button type="button" disabled={disabled} onclick={() => removeSaved(selectedId)}>
          {tr('Delete custom filter')}
        </button>
      {/if}
    {/if}

    <button type="button" disabled={disabled} onclick={() => { if (builderOpen) builderOpen = false; else openBuilder(); }}>
      {builderOpen ? tr('Hide custom filter builder') : tr('Custom filters')}
    </button>
    {#if active}
      <button type="button" disabled={disabled} onclick={() => { selectedId = ''; onapply(emptyDiscoveryFilter()); }}>
        {tr('Clear custom filter')}
      </button>
    {/if}
  </div>

  {#if builderOpen}
    <form bind:this={builderForm} class="builder" novalidate onsubmit={event => { event.preventDefault(); applyDraft(false); }}>
      <fieldset disabled={disabled}>
        <legend>{tr('Build custom discovery filter')}</legend>
        <div class="grid">
          <label>
            {tr('Filter name (optional, to save)')}
            <input type="text" maxlength="64" bind:value={draft.name} placeholder={tr('e.g. Highly rated recent')} />
          </label>
          <label>
            {tr('Release status')}
            <select bind:value={draft.status}>
              <option value="">{tr('Any status')}</option>
              {#each Object.entries(AVAILABILITY_LABELS) as [value, label]}
                <option {value}>{tr(label)}</option>
              {/each}
            </select>
          </label>
          <label>
            {tr('Minimum year')}
            <input type="number" min="1900" max="2100" value={draft.minYear ?? ''} oninput={e => { draft.minYear = numberOrNull(e.currentTarget.value); }} />
          </label>
          <label>
            {tr('Maximum year')}
            <input type="number" min="1900" max="2100" value={draft.maxYear ?? ''} oninput={e => { draft.maxYear = numberOrNull(e.currentTarget.value); }} />
          </label>
          <label>
            {tr('Minimum rating (0-10)')}
            <input type="number" min="0" max="10" step="0.1" value={draft.minRating ?? ''} oninput={e => { draft.minRating = numberOrNull(e.currentTarget.value); }} />
          </label>
          <label>
            {tr('Min runtime (min)')}
            <input type="number" min="1" max="10080" value={draft.minRuntime ?? ''} oninput={e => { draft.minRuntime = numberOrNull(e.currentTarget.value); }} />
          </label>
          <label>
            {tr('Max runtime (min)')}
            <input type="number" min="1" max="10080" value={draft.maxRuntime ?? ''} oninput={e => { draft.maxRuntime = numberOrNull(e.currentTarget.value); }} />
          </label>
          <label>
            {tr('Genre')}
            <input type="text" maxlength="64" bind:value={draft.genre} placeholder={tr('e.g. Drama')} />
          </label>
          <label>
            {tr('Certification')}
            <input type="text" maxlength="32" bind:value={draft.certification} placeholder={tr('e.g. PG-13')} />
          </label>
        </div>
        {#if draftError}<p role="alert">{draftError}</p>{/if}
        <div class="builder-actions">
          <button type="submit" class="primary">{tr('Apply filter')}</button>
          <button aria-keyshortcuts="Control+s Meta+s" type="button" onclick={() => applyDraft(true)}>{tr('Save & apply filter')}</button>
          <button type="button" onclick={() => { draft = emptyDiscoveryFilter(); }}>{tr('Reset fields')}</button>
          <button type="button" onclick={() => { builderOpen = false; }}>{tr('Cancel')}</button>
        </div>
      </fieldset>
    </form>
  {/if}
</section>

<style>
  .discover-filters {
    margin-block: 0.75rem;
  }
  .filter-bar {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: end;
  }
  .presets {
    display: flex;
    flex-wrap: wrap;
    gap: 0.35rem;
  }
  .saved-select {
    min-width: 10rem;
  }
  .builder {
    max-width: none;
    margin-top: 0.75rem;
  }
  .builder fieldset {
    display: block;
    border: 1px solid #cbd5de;
    border-radius: 6px;
    padding: 0.85rem;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(12rem, 1fr));
    gap: 0.65rem;
  }
  .builder-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin-top: 0.75rem;
  }
</style>
