<script lang="ts">
  import { useTranslation } from './i18n';
  import type { FileDeletionMode, LibraryItem, MediaDomain } from './api.generated';
  import { getRecycleBin, removeLibrary } from './api';
  import { MAX_DELETE_FILES } from './recycle-bin-draft';
  import {
    BULK_PREVIEW_PAGE_SIZE,
    LIBRARY_REMOVE_CHUNK_SIZE,
    formatBulkPartialFailure,
    runChunked,
    type BulkProgress,
  } from './bulk-runner';

  const tr = useTranslation();

  let { domain, locked, onwrite, onremoved }: {
    domain: MediaDomain;
    locked: boolean;
    onwrite: (writing: boolean) => void;
    onremoved: (count: number) => void;
  } = $props();
  let dialog: HTMLDialogElement;
  let titles = $state.raw<LibraryItem[]>([]);
  let mode = $state<FileDeletionMode | 'keep'>('keep');
  let bin = $state<string | null | undefined>();
  let exclude = $state(false), writing = $state(false), stopRequested = $state(false);
  let error = $state(''), binError = $state(''), progressText = $state('');
  let progress = $state<BulkProgress | null>(null);
  let previewPage = $state(0);
  const files = $derived(titles.reduce((sum, item) => sum + item.statistics.file_count, 0));
  const canExclude = $derived(titles.every(item => domain === 'tv' ? item.tvdb_id : item.tmdb_id));
  const previewPages = $derived(Math.max(1, Math.ceil(titles.length / BULK_PREVIEW_PAGE_SIZE)));
  const visibleTitles = $derived(
    titles.slice(previewPage * BULK_PREVIEW_PAGE_SIZE, (previewPage + 1) * BULK_PREVIEW_PAGE_SIZE),
  );

  export async function choose(items: LibraryItem[]) {
    if (locked || writing || !items.length) return;
    titles = [...items];
    const snapshot = titles;
    mode = 'keep';
    exclude = false;
    bin = undefined;
    binError = '';
    error = '';
    progressText = '';
    progress = null;
    stopRequested = false;
    previewPage = 0;
    dialog.showModal();
    if (!files || files > MAX_DELETE_FILES) return;
    const result = await getRecycleBin(domain);
    if (snapshot !== titles) return;
    if (result.ok) bin = result.data.path;
    else binError = result.error;
  }

  async function confirm() {
    if (locked || writing || error || !dialog.open) return;
    writing = true;
    stopRequested = false;
    progress = null;
    onwrite(true);
    if (titles.length <= LIBRARY_REMOVE_CHUNK_SIZE) {
      const result = await removeLibrary(domain, titles, mode, exclude);
      writing = false;
      onwrite(false);
      if (!result.ok) {
        error = result.error + (mode === 'keep' ? ' Reload before retrying.' : ' Some files may already have been removed. Check the library and file history before retrying.');
        return;
      }
      dialog.close();
      onremoved(titles.length);
      return;
    }

    const noun = domain === 'tv' ? 'series' : 'movies';
    const run = await runChunked({
      items: titles,
      chunkSize: LIBRARY_REMOVE_CHUNK_SIZE,
      isCancelled: () => stopRequested,
      onProgress: next => {
        progress = next;
        progressText = `Removing batch ${next.activeChunk} of ${next.totalChunks} (${next.completedItems} of ${next.totalItems} ${noun})…`;
      },
      execute: async chunk => {
        const chunkFiles = chunk.reduce((sum, item) => sum + item.statistics.file_count, 0);
        const chunkMode: FileDeletionMode | 'keep' = mode !== 'keep' && chunkFiles === 0 ? 'keep' : mode;
        const res = await removeLibrary(domain, chunk, chunkMode, exclude);
        return res.ok
          ? { ok: true, data: chunk.length }
          : { ok: false, error: res.error, uncertain: !res.status || res.status >= 500 };
      },
    });
    writing = false;
    progress = null;
    progressText = '';
    onwrite(false);
    if (run.failedChunks.length || run.cancelled) {
      titles = [...run.remainingItems];
      previewPage = 0;
      error = formatBulkPartialFailure('Removed', noun, run, { selectionPreserved: false });
      if (run.succeededItems.length) onremoved(run.succeededItems.length);
      return;
    }
    dialog.close();
    onremoved(run.succeededItems.length);
  }
</script>

<dialog bind:this={dialog} aria-labelledby="removal-heading" oncancel={event => { if (writing) event.preventDefault(); }}>
  <h2 id="removal-heading">{tr("Remove from library")}</h2>
  <p>{tr("Remove")} {titles.length} {domain === 'tv' ? 'series' : titles.length === 1 ? 'movie' : 'movies'} {tr("and their library settings?")}</p>
  {#if titles.length > LIBRARY_REMOVE_CHUNK_SIZE}
    <p role="note">{tr('Runs in {0} batches of up to {1} titles.', { 0: String(Math.ceil(titles.length / LIBRARY_REMOVE_CHUNK_SIZE)), 1: String(LIBRARY_REMOVE_CHUNK_SIZE) })}</p>
  {/if}
  <ul>{#each visibleTitles as item (item.id)}<li><strong>{item.title}</strong> {item.year ?? ''}<br />{item.path}</li>{/each}</ul>
  {#if previewPages > 1}
    <div class="pager">
      <button type="button" disabled={previewPage === 0} onclick={() => { previewPage = Math.max(0, previewPage - 1); }}>{tr('Previous preview page')}</button>
      <span>{tr('Page')} {previewPage + 1} {tr('of')} {previewPages}</span>
      <button type="button" disabled={previewPage + 1 >= previewPages} onclick={() => { previewPage = Math.min(previewPages - 1, previewPage + 1); }}>{tr('Next preview page')}</button>
    </div>
  {/if}
  <fieldset disabled={writing || !!error}>
    <legend>{tr("Associated files (")}{files})</legend>
    <label><input type="radio" bind:group={mode} value="keep" /> {tr("Keep files on disk")}</label>
    {#if files > MAX_DELETE_FILES}
      <p>{tr("At most")} {MAX_DELETE_FILES} {tr("files can be deleted together. Use the file editor first or keep the files.")}</p>
    {:else if files && binError}
      <p role="alert">{tr("Cannot check the recycle bin.")} {binError}</p>
    {:else if files && bin === undefined}
      <p role="status">{tr("Checking the recycle bin…")}</p>
    {:else if files && bin}
      <label><input type="radio" bind:group={mode} value="recycle" /> {tr("Move files to the recycle bin (")}{bin})</label>
    {:else if files}
      <label><input type="radio" bind:group={mode} value="permanent" /> {tr("Permanently delete files. This cannot be undone.")}</label>
    {/if}
    <label><input type="checkbox" bind:checked={exclude} disabled={!canExclude} /> {tr("Exclude from import lists to prevent automatic re-adding")}</label>
    {#if !canExclude}<p>{tr("Exclusion requires an external ID for every title.")}</p>{/if}
  </fieldset>
  {#if writing}
    <p role="status">{progressText || tr("Removing from library…")}</p>
    {#if progress && progress.totalChunks > 1}
      <progress max={progress.totalItems} value={progress.completedItems} aria-label={tr('Removal batch progress')}></progress>
      <button type="button" disabled={stopRequested} onclick={() => { stopRequested = true; }}>{tr('Stop after current batch')}</button>
    {/if}
  {/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  <button disabled={writing} onclick={() => dialog.close()}>{error ? tr('Close') : tr('Cancel')}</button>
  <button disabled={locked || writing || !!error} onclick={confirm}>
    {mode === 'keep' ? tr('Remove and keep files') : mode === 'recycle' ? tr('Remove and recycle files') : 'Remove and permanently delete files'}
  </button>
</dialog>

<style>
  dialog { max-width: min(36rem, 92vw); color: inherit; background: var(--surface, Canvas); overflow-wrap: anywhere; }
  ul { max-height: 30vh; overflow: auto; }
  label { display: block; margin: 0.6rem 0; }
  fieldset { margin-bottom: 1rem; }
  dialog::backdrop { background: #0008; }
  .pager { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; margin-block: 0.5rem; }
</style>
