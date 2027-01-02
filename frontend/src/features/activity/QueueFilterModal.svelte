<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { DownloadStatus } from '../../lib/api.generated';
  import {
    FILTER_OPERATOR_LABELS,
    MAX_QUEUE_CUSTOM_FILTERS,
    QUEUE_FILTER_FIELD_LABELS,
    QUEUE_FILTER_PRESETS,
    defaultQueueActiveFilter,
    type FilterOperator,
    type QueueActiveFilter,
    type QueueCustomFilter,
    type QueueCustomFilterField,
    type QueueFilterCondition,
    type QueueProtocol,
  } from '../../lib/queue-options';

  const tr = useTranslation();

  let {
    filter,
    customFilters,
    clients,
    onapply,
    onsavecustom,
    onclose,
  }: {
    filter: QueueActiveFilter;
    customFilters: QueueCustomFilter[];
    clients: Array<{ id: string; name: string }>;
    onapply: (next: QueueActiveFilter) => void;
    onsavecustom: (next: QueueCustomFilter[]) => void;
    onclose: () => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let draft = $state<QueueActiveFilter>(untrack(() => ({ ...filter })));
  let filters = $state<QueueCustomFilter[]>(
    untrack(() => customFilters.map(item => ({ ...item, conditions: item.conditions.map(c => ({ ...c })) }))),
  );
  let editingId = $state<string | null>(null);
  let builderName = $state('');
  let conditions = $state<QueueFilterCondition[]>([{ field: 'name', operator: 'contains', value: '' }]);
  let builderError = $state('');

  const STATUS_OPTIONS: readonly DownloadStatus[] = [
    'downloading', 'queued', 'paused', 'stalled', 'completed', 'warning', 'failed', 'unknown',
  ];
  const FIELDS = Object.keys(QUEUE_FILTER_FIELD_LABELS) as QueueCustomFilterField[];
  const OPERATORS = Object.keys(FILTER_OPERATOR_LABELS) as FilterOperator[];

  function addCondition() {
    if (conditions.length >= 12) return;
    conditions = [...conditions, { field: 'name', operator: 'contains', value: '' }];
  }

  function removeCondition(index: number) {
    if (conditions.length <= 1) return;
    conditions = conditions.filter((_, i) => i !== index);
  }

  function resetBuilder() {
    editingId = null;
    builderName = '';
    conditions = [{ field: 'name', operator: 'contains', value: '' }];
    builderError = '';
  }

  function editCustom(item: QueueCustomFilter) {
    editingId = item.id;
    builderName = item.name;
    conditions = item.conditions.map(c => ({ ...c }));
    builderError = '';
  }

  function deleteCustom(id: string) {
    filters = filters.filter(item => item.id !== id);
    if (draft.customFilterId === id) draft.customFilterId = '';
    if (editingId === id) resetBuilder();
    onsavecustom(filters);
  }

  function saveCustom() {
    builderError = '';
    if (!editingId && filters.length >= MAX_QUEUE_CUSTOM_FILTERS) {
      builderError = `Remove a filter before adding another. You can save up to ${MAX_QUEUE_CUSTOM_FILTERS} queue filters.`;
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
    const id = editingId ?? `qf-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`;
    const nextItem: QueueCustomFilter = { id, name: cleanName, conditions: cleanConditions };
    filters = editingId
      ? filters.map(item => (item.id === editingId ? nextItem : item))
      : [...filters, nextItem];
    onsavecustom(filters);
    draft.customFilterId = id;
    resetBuilder();
  }

  function applyAndClose() {
    onapply({ ...draft });
    dialog.close();
  }

  function clearAll() {
    draft = defaultQueueActiveFilter();
    onapply({ ...draft });
    dialog.close();
  }

  onMount(() => {
    dialog.showModal();
  });
</script>

<dialog bind:this={dialog} class="queue-filter-dialog" aria-labelledby="queue-filter-title" {onclose}>
  <header class="modal-header">
    <h2 id="queue-filter-title">{tr('Queue filters')}</h2>
    <button type="button" onclick={() => dialog.close()}>{tr('Close')}</button>
  </header>

  <form onsubmit={(e) => { e.preventDefault(); applyAndClose(); }}>
    <fieldset>
      <legend>{tr('Quick filters')}</legend>
      <div class="filter-grid">
        <label>
          {tr('Queue preset')}
          <select bind:value={draft.preset}>
            {#each QUEUE_FILTER_PRESETS as preset (preset.value)}
              <option value={preset.value}>{tr(preset.label)}</option>
            {/each}
          </select>
        </label>
        <label>
          {tr('Download client')}
          <select bind:value={draft.clientId}>
            <option value="">{tr('All download clients')}</option>
            {#each clients as client (client.id)}
              <option value={client.id}>{client.name}</option>
            {/each}
          </select>
        </label>
        <label>
          {tr('Protocol')}
          <select
            value={draft.protocol}
            onchange={(e) => { draft.protocol = e.currentTarget.value as '' | QueueProtocol; }}
          >
            <option value="">{tr('All protocols')}</option>
            <option value="torrent">{tr('Torrent')}</option>
            <option value="usenet">{tr('Usenet')}</option>
            <option value="unknown">{tr('Unknown')}</option>
          </select>
        </label>
        <label>
          {tr('Client status')}
          <select
            value={draft.status}
            onchange={(e) => { draft.status = e.currentTarget.value as '' | DownloadStatus; }}
          >
            <option value="">{tr('All statuses')}</option>
            {#each STATUS_OPTIONS as status (status)}
              <option value={status}>{status}</option>
            {/each}
          </select>
        </label>
      </div>
    </fieldset>

    <fieldset>
      <legend>{tr('Saved custom filters')}</legend>
      {#if filters.length}
        <ul class="saved-list">
          {#each filters as item (item.id)}
            <li class:selected={draft.customFilterId === item.id}>
              <label class="radio-choice">
                <input
                  type="radio"
                  name="active-queue-custom-filter"
                  checked={draft.customFilterId === item.id}
                  onchange={() => { draft.customFilterId = item.id; }}
                />
                <span>
                  <strong>{item.name}</strong>
                  <small>{item.conditions.map(c => `${QUEUE_FILTER_FIELD_LABELS[c.field]} ${FILTER_OPERATOR_LABELS[c.operator]} "${c.value}"`).join(' AND ')}</small>
                </span>
              </label>
              <div class="row-actions">
                <button type="button" onclick={() => editCustom(item)}>{tr('Edit')}</button>
                <button type="button" onclick={() => deleteCustom(item.id)}>{tr('Delete')}</button>
              </div>
            </li>
          {/each}
        </ul>
        {#if draft.customFilterId}
          <button type="button" onclick={() => { draft.customFilterId = ''; }}>{tr('Clear custom filter selection')}</button>
        {/if}
      {:else}
        <p class="empty-note">{tr('No saved custom queue filters yet.')}</p>
      {/if}
    </fieldset>

    <fieldset>
      <legend>{editingId ? tr('Edit custom filter') : tr('Create custom filter')}</legend>
      <label>
        {tr('Custom filter name')}
        <input type="text" maxlength="64" bind:value={builderName} placeholder={tr('e.g. Stalled torrents')} />
      </label>
      {#each conditions as condition, index (index)}
        <div class="condition-row">
          <label>
            {tr('Field')}
            <select bind:value={condition.field}>
              {#each FIELDS as field (field)}
                <option value={field}>{tr(QUEUE_FILTER_FIELD_LABELS[field])}</option>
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
      <button type="button" onclick={clearAll}>{tr('Clear all filters')}</button>
      <button type="button" onclick={() => dialog.close()}>{tr('Cancel')}</button>
      <button type="submit" class="primary">{tr('Apply filters')}</button>
    </footer>
  </form>
</dialog>

<style>
  .queue-filter-dialog {
    width: min(48rem, 95vw);
    max-height: 90vh;
    border: 1px solid var(--line, #cbd5de);
    border-radius: .5rem;
    padding: 1.25rem;
    color: var(--ink, #15212b);
    background: var(--panel, #fff);
    overflow: auto;
  }
  .queue-filter-dialog::backdrop { background: #10233588; }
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
  .filter-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(11rem, 1fr));
    gap: .75rem;
  }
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
