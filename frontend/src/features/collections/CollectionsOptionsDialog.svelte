<script lang="ts">
  import { tick } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import {
    defaultCollectionOverviewOptions,
    type CollectionOverviewOptions,
  } from '../../lib/collections-view';

  const tr = useTranslation();

  let {
    options,
    onchange,
  }: {
    options: CollectionOverviewOptions;
    onchange: (next: CollectionOverviewOptions) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let heading = $state<HTMLHeadingElement>();
  let opener: HTMLElement | null = null;

  export async function open(trigger?: HTMLElement | null) {
    opener = trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    dialog.showModal();
    await tick();
    heading?.focus();
  }

  function update(patch: Partial<CollectionOverviewOptions>) {
    onchange({ ...options, ...patch });
  }
</script>

<dialog
  bind:this={dialog}
  aria-labelledby="collections-options-heading"
  onclose={() => { opener?.focus(); opener = null; }}
>
  <h2 id="collections-options-heading" tabindex="-1" bind:this={heading}>
    {tr('Collection view options')}
  </h2>
  <label>
    {tr('Poster size')}
    <select
      value={options.posterSize}
      onchange={e => update({ posterSize: e.currentTarget.value as CollectionOverviewOptions['posterSize'] })}
    >
      <option value="small">{tr('Small')}</option>
      <option value="medium">{tr('Medium')}</option>
      <option value="large">{tr('Large')}</option>
    </select>
  </label>
  <fieldset>
    <legend>{tr('Visible card details')}</legend>
    <label><input type="checkbox" checked={options.showOverview} onchange={e => update({ showOverview: e.currentTarget.checked })} /> {tr('Collection overview')}</label>
    <label><input type="checkbox" checked={options.showProgress} onchange={e => update({ showProgress: e.currentTarget.checked })} /> {tr('Download progress')}</label>
    <label><input type="checkbox" checked={options.showPolicy} onchange={e => update({ showPolicy: e.currentTarget.checked })} /> {tr('Add policy summary')}</label>
    <label><input type="checkbox" checked={options.showLastSync} onchange={e => update({ showLastSync: e.currentTarget.checked })} /> {tr('Last sync time')}</label>
  </fieldset>
  <div class="dialog-actions">
    <button type="button" onclick={() => onchange(defaultCollectionOverviewOptions())}>{tr('Reset to defaults')}</button>
    <button type="button" class="primary" onclick={() => dialog.close()}>{tr('Done')}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(30rem, 92vw);
    padding: 1.25rem;
    border: 1px solid #cbd5de;
    border-radius: 0.5rem;
    background: #fff;
    color: #243746;
  }
  dialog::backdrop { background: rgba(16, 35, 53, 0.55); }
  h2 { margin: 0 0 0.75rem; }
  fieldset { display: grid; gap: 0.45rem; border: 1px solid #cbd5de; padding: 0.75rem; margin-block: 0.85rem; border-radius: 4px; }
  .dialog-actions { display: flex; justify-content: flex-end; gap: 0.6rem; margin-top: 1rem; }
  :global(html[data-theme='dark']) dialog {
    background: #192632;
    color: #e6eef5;
    border-color: #495d6f;
  }
</style>
