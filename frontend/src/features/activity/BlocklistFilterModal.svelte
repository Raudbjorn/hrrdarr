<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import {
    BLOCKLIST_FILTER_FIELD_LABELS,
    BLOCKLIST_FILTER_PRESETS,
    MAX_BLOCKLIST_CUSTOM_FILTERS,
    type BlocklistCustomFilter,
    type BlocklistCustomFilterField,
    type BlocklistFilterCondition,
    type BlocklistFilterPreset,
  } from '../../lib/blocklist-options';
  import { FILTER_OPERATOR_LABELS, type FilterOperator } from '../../lib/queue-options';

  const tr = useTranslation();

  let {
    preset,
    customFilterId,
    customFilters,
    onapply,
    onsavecustom,
    onclose,
  }: {
    preset: BlocklistFilterPreset;
    customFilterId: string;
    customFilters: BlocklistCustomFilter[];
    onapply: (next: { preset: BlocklistFilterPreset; customFilterId: string }) => void;
    onsavecustom: (next: BlocklistCustomFilter[]) => void;
    onclose: () => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let draftPreset = $state<BlocklistFilterPreset>(untrack(() => preset));
  let draftCustomId = $state<string>(untrack(() => customFilterId));
  let filters = $state<BlocklistCustomFilter[]>(
    untrack(() => customFilters.map(item => ({ ...item, conditions: item.conditions.map(c => ({ ...c })) }))),
  );
  let editingId = $state<string | null>(null);
  let builderName = $state('');
  let conditions = $state<BlocklistFilterCondition[]>([{ field: 'source_title', operator: 'contains', value: '' }]);
  let builderError = $state('');

  const FIELDS = Object.keys(BLOCKLIST_FILTER_FIELD_LABELS) as BlocklistCustomFilterField[];
  const OPERATORS = Object.keys(FILTER_OPERATOR_LABELS) as FilterOperator[];

  function addCondition() {
    if (conditions.length >= 12) return;
    conditions = [...conditions, { field: 'source_title', operator: 'contains', value: '' }];
  }

  function removeCondition(index: number) {
    if (conditions.length <= 1) return;
    conditions = conditions.filter((_, i) => i !== index);
  }

  function resetBuilder() {
    editingId = null;
    builderName = '';
    conditions = [{ field: 'source_title', operator: 'contains', value: '' }];
    builderError = '';
  }

  function editCustom(item: BlocklistCustomFilter) {
    editingId = item.id;
    builderName = item.name;
    conditions = item.conditions.map(c => ({ ...c }));
    builderError = '';
  }

  function deleteCustom(id: string) {
    filters = filters.filter(item => item.id !== id);
    if (draftCustomId === id) draftCustomId = '';
    if (editingId === id) resetBuilder();
    onsavecustom(filters);
  }

  function saveCustom() {
    builderError = '';
    if (editingId === null && filters.length >= MAX_BLOCKLIST_CUSTOM_FILTERS) {
      builderError = `You can save up to ${MAX_BLOCKLIST_CUSTOM_FILTERS} filters. Delete a filter before adding another.`;
      return;
    }
    const cleanName = builderName.trim();
    if (!cleanName || cleanName.length > 64) {
      builderError = 'Enter a filter name between 1 and 64 characters.';
      return;
    }
    const cleanConditions = conditions
      .map(c => ({ ...c, value: c.value.trim() }))
      .filter(c => c.value.length > 0);
    if (!cleanConditions.length) {
      builderError = 'Enter a value for at least one filter condition.';
      return;
    }
    const duplicate = filters.find(
      item => item.name.toLocaleLowerCase() === cleanName.toLocaleLowerCase() && item.id !== editingId,
    );
    if (duplicate) {
      builderError = 'That custom filter name is already in use.';
      return;
    }
    const id = editingId ?? `bf-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`;
    const nextItem: BlocklistCustomFilter = { id, name: cleanName, conditions: cleanConditions };
    filters = editingId
      ? filters.map(item => (item.id === editingId ? nextItem : item))
      : [...filters, nextItem];
    onsavecustom(filters);
    draftCustomId = id;
    resetBuilder();
  }

  function applyAndClose() {
    onapply({ preset: draftPreset, customFilterId: draftCustomId });
    dialog.close();
  }

  function clearAll() {
    draftPreset = 'all';
    draftCustomId = '';
    onapply({ preset: 'all', customFilterId: '' });
    dialog.close();
  }

  onMount(() => {
    dialog.showModal();
  });
</script>

<dialog bind:this={dialog} class="blocklist-filter-dialog" aria-labelledby="blocklist-filter-title" {onclose}>
  <header class="modal-header">
    <h2 id="blocklist-filter-title">{tr('Blocklist custom filters')}</h2>
    <button type="button" onclick={() => dialog.close()}>{tr('Close')}</button>
  </header>

  <form onsubmit={(e) => { e.preventDefault(); applyAndClose(); }}>
    <fieldset>
      <legend>{tr('Quick preset')}</legend>
      <label class="preset-row">
        <span>{tr('Entry filter preset')}</span>
        <select bind:value={draftPreset}>
          {#each BLOCKLIST_FILTER_PRESETS as item (item.value)}
            <option value={item.value}>{tr(item.label)}</option>
          {/each}
        </select>
      </label>
    </fieldset>

    <fieldset>
      <legend>{tr('Saved custom filters')}</legend>
      {#if filters.length}
        <ul class="saved-list">
          {#each filters as item (item.id)}
            <li class:selected={draftCustomId === item.id}>
              <label class="radio-choice">
                <input
                  type="radio"
                  name="active-blocklist-custom-filter"
                  checked={draftCustomId === item.id}
                  onchange={() => { draftCustomId = item.id; }}
                />
                <span>
                  <strong>{item.name}</strong>
                  <small>{item.conditions.map(c => `${BLOCKLIST_FILTER_FIELD_LABELS[c.field]} ${FILTER_OPERATOR_LABELS[c.operator]} "${c.value}"`).join(' AND ')}</small>
                </span>
              </label>
              <div class="row-actions">
                <button type="button" onclick={() => editCustom(item)}>{tr('Edit')}</button>
                <button type="button" onclick={() => deleteCustom(item.id)}>{tr('Delete')}</button>
              </div>
            </li>
          {/each}
        </ul>
        {#if draftCustomId}
          <button type="button" onclick={() => { draftCustomId = ''; }}>{tr('Clear custom filter selection')}</button>
        {/if}
      {:else}
        <p class="empty-note">{tr('No saved custom blocklist filters yet.')}</p>
      {/if}
    </fieldset>

    <fieldset>
      <legend>{editingId ? tr('Edit custom filter') : tr('Create custom filter')}</legend>
      <label>
        {tr('Custom filter name')}
        <input type="text" maxlength="64" bind:value={builderName} placeholder={tr('e.g. Remux failures')} />
      </label>
      {#each conditions as condition, index (index)}
        <div class="condition-row">
          <label>
            {tr('Field')}
            <select bind:value={condition.field}>
              {#each FIELDS as field (field)}
                <option value={field}>{tr(BLOCKLIST_FILTER_FIELD_LABELS[field])}</option>
              {/each}
            </select>
          </label>
          <label>
            {tr('Condition')}
            <select bind:value={condition.operator}>
              {#each OPERATORS as op (op)}
                <option value={op}>{tr(FILTER_OPERATOR_LABELS[op])}</option>
              {/each}
            </select>
          </label>
          <label>
            {tr('Value')}
            <input type="text" maxlength="120" bind:value={condition.value} placeholder={tr('Match value')} />
          </label>
          {#if conditions.length > 1}
            <button type="button" onclick={() => removeCondition(index)}>{tr('Remove rule')}</button>
          {/if}
        </div>
      {/each}
      {#if builderError}<p class="error" role="alert">{builderError}</p>{/if}
      <div class="builder-actions">
        <button type="button" disabled={conditions.length >= 12} onclick={addCondition}>{tr('Add rule')}</button>
        <button aria-keyshortcuts="Control+s Meta+s" type="button" onclick={saveCustom}>{editingId ? tr('Update custom filter') : tr('Save custom filter')}</button>
        {#if editingId}
          <button type="button" onclick={resetBuilder}>{tr('Cancel edit')}</button>
        {/if}
      </div>
    </fieldset>

    <footer class="modal-footer">
      <button type="button" onclick={clearAll}>{tr('Clear custom filters')}</button>
      <button type="button" onclick={() => dialog.close()}>{tr('Cancel')}</button>
      <button type="submit" class="primary">{tr('Apply custom filters')}</button>
    </footer>
  </form>
</dialog>

<style>
  .blocklist-filter-dialog {
    width: min(48rem, 95vw);
    max-height: 90vh;
    border: 1px solid var(--line, #cbd5de);
    border-radius: .5rem;
    padding: 1.25rem;
    color: var(--ink, #15212b);
    background: var(--panel, #fff);
    overflow: auto;
  }
  .blocklist-filter-dialog::backdrop { background: #10233588; }
  .modal-header {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 1rem;
    border-bottom: 1px solid var(--line, #dce3e9);
    padding-bottom: .65rem;
    margin-bottom: 1rem;
  }
  .modal-header h2 { margin: 0; font-size: 1.2rem; }
  form { display: grid; gap: 1rem; max-width: none; margin: 0; }
  fieldset {
    display: grid;
    gap: .65rem;
    margin: 0;
    padding: .8rem .95rem;
    border: 1px solid var(--line, #dce3e9);
    border-radius: .35rem;
  }
  legend { font-weight: 700; padding: 0 .35rem; }
  .preset-row { max-width: 18rem; }
  .saved-list { list-style: none; padding: 0; margin: 0; display: grid; gap: .5rem; }
  .saved-list li {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    align-items: center;
    gap: .6rem;
    padding: .5rem .65rem;
    border: 1px solid var(--line, #dce3e9);
    border-radius: .35rem;
  }
  .saved-list li.selected { border-color: #245ba8; }
  .radio-choice {
    display: flex;
    align-items: start;
    gap: .5rem;
    flex: 1 1 16rem;
    cursor: pointer;
  }
  .radio-choice input { width: 1.15rem; height: 1.15rem; margin-top: .2rem; }
  .radio-choice span { display: grid; gap: .15rem; }
  .radio-choice small, .empty-note { color: var(--muted, #475569); font-weight: 400; margin: 0; }
  .condition-row {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(9rem, 1fr));
    gap: .55rem;
    align-items: end;
  }
  .row-actions, .builder-actions, .modal-footer {
    display: flex;
    flex-wrap: wrap;
    gap: .5rem;
    align-items: center;
  }
  .modal-footer {
    justify-content: flex-end;
    padding-top: .65rem;
    border-top: 1px solid var(--line, #dce3e9);
  }
</style>
