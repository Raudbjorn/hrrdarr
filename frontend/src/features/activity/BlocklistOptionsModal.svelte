<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import {
    BLOCKLIST_COLUMN_KEYS,
    BLOCKLIST_COLUMN_LABELS,
    BLOCKLIST_PAGE_SIZES,
    defaultBlocklistTableOptions,
    type BlocklistPageSize,
    type BlocklistTableOptions,
  } from '../../lib/blocklist-options';

  const tr = useTranslation();

  let {
    options,
    onsave,
    onclose,
  }: {
    options: BlocklistTableOptions;
    onsave: (next: BlocklistTableOptions) => void;
    onclose: () => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let draft = $state<BlocklistTableOptions>(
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
    draft = defaultBlocklistTableOptions();
  }

  onMount(() => {
    dialog.showModal();
  });
</script>

<dialog bind:this={dialog} class="blocklist-options-dialog" aria-labelledby="blocklist-options-title" {onclose}>
  <header class="modal-header">
    <h2 id="blocklist-options-title">{tr('Blocklist table options')}</h2>
    <button type="button" onclick={() => dialog.close()}>{tr('Close')}</button>
  </header>
  <form onsubmit={(e) => { e.preventDefault(); apply(); }}>
    <fieldset>
      <legend>{tr('Paging')}</legend>
      <label class="page-size-row">
        <span>{tr('Entries per page')}</span>
        <select
          value={String(draft.pageSize)}
          onchange={(e) => { draft.pageSize = Number(e.currentTarget.value) as BlocklistPageSize; }}
        >
          {#each BLOCKLIST_PAGE_SIZES as size (size)}
            <option value={String(size)}>{size}</option>
          {/each}
        </select>
      </label>
    </fieldset>

    <fieldset>
      <legend>{tr('Visible columns')}</legend>
      <div class="column-grid">
        {#each BLOCKLIST_COLUMN_KEYS as key (key)}
          <label class="column-option">
            <input type="checkbox" bind:checked={draft.columns[key]} />
            <span>{tr(BLOCKLIST_COLUMN_LABELS[key])}</span>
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
  .blocklist-options-dialog {
    width: min(38rem, 94vw);
    max-height: 90vh;
    border: 1px solid var(--line, #cbd5de);
    border-radius: .5rem;
    padding: 1.25rem;
    color: var(--ink, #15212b);
    background: var(--panel, #fff);
    overflow: auto;
  }
  .blocklist-options-dialog::backdrop { background: #10233588; }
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
