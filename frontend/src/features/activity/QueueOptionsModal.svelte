<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import {
    QUEUE_COLUMN_KEYS,
    QUEUE_COLUMN_LABELS,
    QUEUE_PAGE_SIZES,
    defaultQueueTableOptions,
    type QueuePageSize,
    type QueueTableOptions,
  } from '../../lib/queue-options';

  const tr = useTranslation();

  let {
    options,
    onsave,
    onclose,
  }: {
    options: QueueTableOptions;
    onsave: (next: QueueTableOptions) => void;
    onclose: () => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let draft = $state<QueueTableOptions>(
    untrack(() => ({
      ...options,
      columns: { ...options.columns },
    })),
  );

  function apply() {
    onsave({
      ...draft,
      columns: { ...draft.columns },
    });
    dialog.close();
  }

  function resetDefaults() {
    draft = defaultQueueTableOptions();
  }

  onMount(() => {
    dialog.showModal();
  });
</script>

<dialog bind:this={dialog} class="queue-options-dialog" aria-labelledby="queue-options-title" {onclose}>
  <header class="modal-header">
    <h2 id="queue-options-title">{tr('Queue table options')}</h2>
    <button type="button" onclick={() => dialog.close()}>{tr('Close')}</button>
  </header>
  <form onsubmit={(e) => { e.preventDefault(); apply(); }}>
    <fieldset>
      <legend>{tr('Queue visibility and paging')}</legend>
      <label class="option-row">
        <input type="checkbox" bind:checked={draft.showUnknownSeriesItems} />
        <span>
          <strong>{tr('Show unknown series items')}</strong>
          <small>{tr('Include TV downloads that do not yet match a tracked library series or episode.')}</small>
        </span>
      </label>
      <label class="option-row">
        <input type="checkbox" bind:checked={draft.showUnknownMovieItems} />
        <span>
          <strong>{tr('Show unknown movie items')}</strong>
          <small>{tr('Include movie downloads that do not yet match a tracked library movie.')}</small>
        </span>
      </label>
      <label class="page-size-row">
        <span>{tr('Items per page')}</span>
        <select
          value={String(draft.pageSize)}
          onchange={(e) => { draft.pageSize = Number(e.currentTarget.value) as QueuePageSize; }}
        >
          {#each QUEUE_PAGE_SIZES as size (size)}
            <option value={String(size)}>{size}</option>
          {/each}
        </select>
      </label>
    </fieldset>

    <fieldset>
      <legend>{tr('Visible columns')}</legend>
      <div class="column-grid">
        {#each QUEUE_COLUMN_KEYS as key (key)}
          <label class="column-option">
            <input type="checkbox" bind:checked={draft.columns[key]} />
            <span>{tr(QUEUE_COLUMN_LABELS[key])}</span>
          </label>
        {/each}
      </div>
    </fieldset>

    <footer class="modal-footer">
      <button type="button" onclick={resetDefaults}>{tr('Reset defaults')}</button>
      <button type="button" onclick={() => dialog.close()}>{tr('Cancel')}</button>
      <button aria-keyshortcuts="Control+s Meta+s" type="submit" class="primary">{tr('Save options')}</button>
    </footer>
  </form>
</dialog>

<style>
  .queue-options-dialog {
    width: min(40rem, 94vw);
    max-height: 90vh;
    border: 1px solid var(--line, #cbd5de);
    border-radius: .5rem;
    padding: 1.25rem;
    color: var(--ink, #15212b);
    background: var(--panel, #fff);
    overflow: auto;
  }
  .queue-options-dialog::backdrop { background: #10233588; }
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
    gap: .55rem;
    margin: 0;
    padding: .75rem .9rem;
    border: 1px solid var(--line, #dce3e9);
    border-radius: .35rem;
  }
  legend { font-weight: 700; padding: 0 .35rem; }
  .option-row {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: .6rem;
    align-items: start;
    padding: .25rem 0;
    cursor: pointer;
    min-height: 2.5rem;
  }
  .option-row input { width: 1.15rem; height: 1.15rem; margin: .2rem 0 0; }
  .option-row span { display: grid; gap: .15rem; }
  .option-row small { color: var(--muted, #475569); font-weight: 400; }
  .page-size-row { display: grid; gap: .3rem; max-width: 12rem; }
  .column-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(11rem, 1fr));
    gap: .45rem .8rem;
  }
  .column-option {
    display: flex;
    align-items: center;
    gap: .5rem;
    min-height: 2.25rem;
    font-weight: 500;
    cursor: pointer;
  }
  .column-option input { width: 1.15rem; height: 1.15rem; }
  .modal-footer {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: .6rem;
    padding-top: .65rem;
    border-top: 1px solid var(--line, #dce3e9);
  }
</style>
