<script lang="ts">
  import { tick } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { LibraryLayout, LibrarySort, MediaDomain } from '../../lib/api.generated';
  import { columnKeys, columns as columnLabels } from '../../lib/display';
  import {
    PAGE_SIZE_OPTIONS,
    defaultLibraryViewOptions,
    effectiveColumns,
    type CardSize,
    type LibraryPageSize,
    type LibraryViewOptions,
  } from '../../lib/library-index-state';

  const tr = useTranslation();

  let {
    domain,
    layout,
    serverColumns,
    serverPageSize,
    options,
    onchange,
  }: {
    domain: MediaDomain;
    layout: LibraryLayout;
    serverColumns?: readonly LibrarySort[];
    serverPageSize: number;
    options: LibraryViewOptions;
    onchange: (next: LibraryViewOptions) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let opener: HTMLElement | null = null;
  let heading = $state<HTMLHeadingElement>();

  const activeColumns = $derived(effectiveColumns(domain, serverColumns, options));
  const headingText = $derived(
    layout === 'table'
      ? tr('Table options')
      : layout === 'posters'
        ? tr('Poster options')
        : tr('Overview options'),
  );

  export async function open(trigger?: HTMLElement | null) {
    opener = trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    dialog.showModal();
    await tick();
    heading?.focus();
  }

  function close() {
    if (dialog.open) dialog.close();
  }

  function handleClose() {
    opener?.focus();
    opener = null;
  }

  function update(patch: Partial<LibraryViewOptions>) {
    onchange({ ...options, ...patch });
  }

  function toggleColumn(key: LibrarySort, checked: boolean) {
    const next = columnKeys(domain).filter(col =>
      col === key ? checked : activeColumns.includes(col),
    );
    update({ columnsOverride: next });
  }

  function resetDefaults() {
    onchange(defaultLibraryViewOptions());
  }
</script>

<dialog bind:this={dialog} aria-labelledby="library-options-heading" onclose={handleClose}>
  <h2 id="library-options-heading" tabindex="-1" bind:this={heading}>{headingText}</h2>
  <p class="hint">
    {tr('View options apply immediately and are saved in this browser for')}
    {domain === 'tv' ? tr('TV series') : tr('Movies')}.
  </p>

  <div class="section">
    <label>
      {tr('Titles per page')}
      <select
        value={options.pageSizeOverride === null ? '' : String(options.pageSizeOverride)}
        onchange={event => {
          const raw = event.currentTarget.value;
          update({ pageSizeOverride: raw ? (Number(raw) as LibraryPageSize) : null });
        }}
      >
        <option value="">{tr('Server default')} ({serverPageSize})</option>
        {#each PAGE_SIZE_OPTIONS as size (size)}
          <option value={String(size)}>{size}</option>
        {/each}
      </select>
    </label>
  </div>

  {#if layout === 'table'}
    <fieldset class="columns-grid">
      <legend>{tr('Visible columns')}</legend>
      {#each columnKeys(domain) as key (key)}
        <label>
          <input
            type="checkbox"
            checked={activeColumns.includes(key)}
            onchange={event => toggleColumn(key, event.currentTarget.checked)}
          />
          {tr(columnLabels[key])}
        </label>
      {/each}
    </fieldset>
  {:else if layout === 'posters'}
    <div class="section">
      <label>
        {tr('Poster size')}
        <select
          value={options.posterSize}
          onchange={event => update({ posterSize: event.currentTarget.value as CardSize })}
        >
          <option value="small">{tr('Small')}</option>
          <option value="medium">{tr('Medium')}</option>
          <option value="large">{tr('Large')}</option>
        </select>
      </label>
    </div>
    <fieldset class="toggles">
      <legend>{tr('Poster details')}</legend>
      <label><input type="checkbox" checked={options.showMonitoring} onchange={e => update({ showMonitoring: e.currentTarget.checked })} /> {tr('Show monitoring status')}</label>
      <label><input type="checkbox" checked={options.showProfile} onchange={e => update({ showProfile: e.currentTarget.checked })} /> {tr('Show quality profile')}</label>
      <label><input type="checkbox" checked={options.showSize} onchange={e => update({ showSize: e.currentTarget.checked })} /> {tr('Show size on disk')}</label>
      <label><input type="checkbox" checked={options.showProgress} onchange={e => update({ showProgress: e.currentTarget.checked })} /> {tr('Show file progress')}</label>
    </fieldset>
  {:else}
    <div class="section">
      <label>
        {tr('Poster size')}
        <select
          value={options.overviewSize}
          onchange={event => update({ overviewSize: event.currentTarget.value as CardSize })}
        >
          <option value="small">{tr('Small')}</option>
          <option value="medium">{tr('Medium')}</option>
          <option value="large">{tr('Large')}</option>
        </select>
      </label>
    </div>
    <fieldset class="toggles">
      <legend>{tr('Overview fields')}</legend>
      <label><input type="checkbox" checked={options.showOverviewText} onchange={e => update({ showOverviewText: e.currentTarget.checked })} /> {tr('Show detailed overview')}</label>
      <label><input type="checkbox" checked={options.showStatus} onchange={e => update({ showStatus: e.currentTarget.checked })} /> {tr('Show status')}</label>
      <label><input type="checkbox" checked={options.showNetworkOrStudio} onchange={e => update({ showNetworkOrStudio: e.currentTarget.checked })} /> {domain === 'tv' ? tr('Show network') : tr('Show studio')}</label>
      <label><input type="checkbox" checked={options.showMonitoring} onchange={e => update({ showMonitoring: e.currentTarget.checked })} /> {tr('Show monitoring')}</label>
      <label><input type="checkbox" checked={options.showProfile} onchange={e => update({ showProfile: e.currentTarget.checked })} /> {tr('Show quality profile')}</label>
      <label><input type="checkbox" checked={options.showSize} onchange={e => update({ showSize: e.currentTarget.checked })} /> {tr('Show size on disk')}</label>
      <label><input type="checkbox" checked={options.showProgress} onchange={e => update({ showProgress: e.currentTarget.checked })} /> {tr('Show file progress')}</label>
      <label><input type="checkbox" checked={options.showRuntime} onchange={e => update({ showRuntime: e.currentTarget.checked })} /> {tr('Show runtime')}</label>
      <label><input type="checkbox" checked={options.showRating} onchange={e => update({ showRating: e.currentTarget.checked })} /> {tr('Show rating')}</label>
      <label><input type="checkbox" checked={options.showGenres} onchange={e => update({ showGenres: e.currentTarget.checked })} /> {tr('Show genres')}</label>
      <label><input type="checkbox" checked={options.showPath} onchange={e => update({ showPath: e.currentTarget.checked })} /> {tr('Show path')}</label>
    </fieldset>
  {/if}

  <div class="dialog-actions">
    <button type="button" onclick={resetDefaults}>{tr('Reset to defaults')}</button>
    <button type="button" class="primary" onclick={close}>{tr('Done')}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(40rem, 94vw);
    max-height: 85vh;
    overflow: auto;
    padding: 1.25rem;
    border: 1px solid #cbd5de;
    border-radius: 0.5rem;
    background: #fff;
    color: #243746;
  }
  dialog::backdrop {
    background: rgba(16, 35, 53, 0.55);
  }
  h2 {
    margin: 0 0 0.4rem;
  }
  .hint {
    margin: 0 0 0.85rem;
    color: var(--muted, #485f72);
    font-size: 0.9rem;
  }
  .section {
    margin-block: 0.75rem;
  }
  fieldset {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(12rem, 1fr));
    gap: 0.5rem 0.85rem;
    padding: 0.75rem;
    margin-block: 0.85rem;
    border: 1px solid #cbd5de;
    border-radius: 4px;
  }
  legend {
    font-weight: 650;
    padding-inline: 0.25rem;
  }
  .dialog-actions {
    display: flex;
    justify-content: flex-end;
    gap: 0.6rem;
    margin-top: 1rem;
  }
  :global(html[data-theme='dark']) dialog {
    background: #192632;
    color: #e6eef5;
    border-color: #495d6f;
  }
</style>
