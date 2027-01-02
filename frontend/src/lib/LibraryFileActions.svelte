<script lang="ts">
  import { useTranslation } from './i18n';
  import { onDestroy } from 'svelte';
  import { queueSeriesFileDeletion } from './api';
  import type { LibraryItem, MediaDomain, RenameCommandDetail } from './api.generated';
  import { deleteSelection, prepareDeletion, selectionRename } from './library-files';
  import { runRename, summarize } from './rename-state';
  import {
    BULK_PREVIEW_PAGE_SIZE,
    LIBRARY_RENAME_CHUNK_SIZE,
    LIBRARY_SERIES_DELETE_CHUNK_SIZE,
    formatBulkPartialFailure,
    runChunked,
    type BulkProgress,
  } from './bulk-runner';

  const tr = useTranslation();

  let { domain, items, disabled, onwrite, onchanged }: {
    domain: MediaDomain;
    items: LibraryItem[];
    disabled: boolean;
    onwrite: (busy: boolean) => void;
    onchanged: (event: { domain: MediaDomain; owners: number[] }) => void;
  } = $props();
  let dialog: HTMLDialogElement;
  let action = $state<'rename' | 'delete' | 'queue'>('rename');
  let preparing = $state(false), writing = $state(false), stopRequested = $state(false);
  let deletion = $state.raw<Awaited<ReturnType<typeof prepareDeletion>>>();
  let status = $state(''), error = $state('');
  let batchNotes = $state<string[]>([]);
  let progress = $state<BulkProgress | null>(null);
  let previewPage = $state(0);
  let generation = 0;
  onDestroy(() => { ++generation; });
  const ids = $derived(items.map(item => item.id));
  const blocked = $derived(disabled || !ids.length || items.some(item => item.media_type !== domain));
  const previewPages = $derived(Math.max(1, Math.ceil(items.length / BULK_PREVIEW_PAGE_SIZE)));
  const visibleItems = $derived(
    items.slice(previewPage * BULK_PREVIEW_PAGE_SIZE, (previewPage + 1) * BULK_PREVIEW_PAGE_SIZE),
  );
  const renameBatches = $derived(Math.ceil(ids.length / LIBRARY_RENAME_CHUNK_SIZE));

  async function review(choice: typeof action) {
    if (blocked || writing) return;
    const token = ++generation;
    error = status = '';
    batchNotes = [];
    progress = null;
    stopRequested = false;
    previewPage = 0;
    action = choice;
    preparing = choice !== 'rename';
    deletion = undefined;
    dialog.showModal();
    if (!preparing) return;
    const result = await prepareDeletion(domain, ids, () => token === generation);
    if (token !== generation) return;
    deletion = result;
    preparing = false;
  }

  async function confirm() {
    if (blocked || preparing || writing || (action !== 'rename' && !deletion?.ok)) return;
    const token = generation, current = () => token === generation;
    const scope = { domain, owners: ids };
    writing = true;
    stopRequested = false;
    progress = null;
    onwrite(true);
    try {
      if (action === 'queue') {
        status = 'Queuing file deletion…';
        if (ids.length <= LIBRARY_SERIES_DELETE_CHUNK_SIZE) {
          const result = await queueSeriesFileDeletion({ series_ids: ids });
          status = result.ok ? `Deletion requested for ${ids.length} series. Refresh after the commands finish.` : '';
          if (!result.ok) error = result.error;
        } else {
          const run = await runChunked({
            items: ids,
            chunkSize: LIBRARY_SERIES_DELETE_CHUNK_SIZE,
            isCurrent: current,
            isCancelled: () => stopRequested,
            onProgress: next => {
              progress = next;
              status = `Queuing deletion batch ${next.activeChunk} of ${next.totalChunks} (${next.completedItems} of ${next.totalItems} series)…`;
            },
            execute: async chunk => {
              const res = await queueSeriesFileDeletion({ series_ids: chunk });
              return res.ok
                ? { ok: true, data: chunk.length }
                : { ok: false, error: res.error, uncertain: !res.status || res.status >= 500 };
            },
          });
          if (run.failedChunks.length || run.cancelled) {
            error = formatBulkPartialFailure('Deletion requested for', 'series', run, { selectionPreserved: false });
            status = run.succeededItems.length
              ? `Deletion requested for ${run.succeededItems.length} of ${ids.length} series. Refresh after the commands finish.`
              : '';
          } else {
            status = `Deletion requested for ${run.succeededItems.length} series across ${Math.ceil(ids.length / LIBRARY_SERIES_DELETE_CHUNK_SIZE)} batches. Refresh after the commands finish.`;
          }
        }
      } else if (deletion?.ok) {
        status = 'Deleting files…';
        const result = await deleteSelection(deletion.data, current);
        status = result.ok ? result.data : '';
        if (!result.ok) error = result.error;
      } else if (ids.length <= LIBRARY_RENAME_CHUNK_SIZE) {
        status = 'Submitting rename…';
        const result = await runRename(selectionRename(domain, ids), command => {
          status = `Rename ${command.status} (${command.id})`;
        }, current);
        if (result.ok) {
          const text = summarize(result.detail);
          if (result.detail.status !== 'succeeded' || result.detail.items_failed > 0 || result.detail.bounded) {
            error = `${text} (command ${result.detail.id})`;
            status = '';
          } else {
            status = text;
          }
        } else {
          status = '';
          error = result.commandId ? `${result.error} (command ${result.commandId})` : result.error;
        }
      } else {
        const noun = domain === 'tv' ? 'series' : 'movies';
        const run = await runChunked<number, RenameCommandDetail>({
          items: ids,
          chunkSize: LIBRARY_RENAME_CHUNK_SIZE,
          isCurrent: current,
          isCancelled: () => stopRequested,
          onProgress: next => {
            progress = next;
            status = `Renaming batch ${next.activeChunk} of ${next.totalChunks} (${next.completedItems} of ${next.totalItems} ${noun})…`;
          },
          execute: async (chunk, idx, totalChunks) => {
            const res = await runRename(selectionRename(domain, chunk), command => {
              status = `Rename batch ${idx + 1} of ${totalChunks}: ${command.status} (${command.id})`;
            }, current);
            if (!res.ok) {
              return {
                ok: false,
                error: res.commandId ? `${res.error} (command ${res.commandId})` : res.error,
                uncertain: !!res.uncertain,
              };
            }
            if (res.detail.status !== 'succeeded') {
              return {
                ok: false,
                error: `${summarize(res.detail)} (command ${res.detail.id})`,
                uncertain: false,
              };
            }
            return { ok: true, data: res.detail };
          },
        });
        let totalRenamed = 0;
        let totalUnchanged = 0;
        let totalFailedFiles = 0;
        const attentionNotes: string[] = [];
        for (let idx = 0; idx < run.succeeded.length; idx++) {
          const detail = run.succeeded[idx];
          totalRenamed += detail.items_renamed;
          totalUnchanged += detail.items_unchanged;
          totalFailedFiles += detail.items_failed;
          if (detail.items_failed > 0 || detail.bounded) {
            attentionNotes.push(`Command ${detail.id}: ${summarize(detail)}`);
          }
        }
        for (const failed of run.failedChunks) {
          attentionNotes.push(`Batch ${failed.chunkIndex + 1}: ${failed.error}`);
        }
        batchNotes = attentionNotes;
        if (run.failedChunks.length || run.cancelled) {
          error = formatBulkPartialFailure('Renamed files for', noun, run, { selectionPreserved: false });
          if (totalFailedFiles > 0) {
            error += ` ${totalFailedFiles} files failed within completed batches.`;
          }
          status = run.succeededItems.length
            ? `Completed ${run.succeeded.length} rename ${run.succeeded.length === 1 ? 'batch' : 'batches'} (${totalRenamed} renamed, ${totalUnchanged} unchanged, ${totalFailedFiles} failed).`
            : '';
        } else if (totalFailedFiles > 0 || attentionNotes.length > 0) {
          error = `Rename completed with unresolved items across ${run.succeeded.length} batches (${totalRenamed} renamed, ${totalUnchanged} unchanged, ${totalFailedFiles} failed). Review batch details below.`;
          status = '';
        } else {
          status = `Renamed files for ${run.succeededItems.length} ${noun} across ${run.succeeded.length} batches (${totalRenamed} renamed, ${totalUnchanged} unchanged).`;
        }
      }
    } finally {
      writing = false;
      progress = null;
      onwrite(false);
      if (dialog.open) dialog.close();
      onchanged(scope);
    }
  }
</script>

<button disabled={blocked} onclick={() => review('rename')}>{tr("Rename files")}</button>
<button disabled={blocked} onclick={() => review('delete')}>{tr("Delete files")}</button>
{#if domain === 'tv'}
  <button disabled={blocked} onclick={() => review('queue')}>{tr("Queue deletion of all series files")}</button>
{/if}
{#if !writing && status}<p role="status">{status}</p>{/if}
{#if error}<p role="alert">{tr(error)}</p>{/if}
{#if !writing && batchNotes.length}
  <ul class="batch-notes" aria-label={tr('Rename batch details')}>
    {#each batchNotes as note}<li>{note}</li>{/each}
  </ul>
{/if}
<dialog bind:this={dialog} aria-labelledby="library-files-heading" oncancel={event => { if (writing) event.preventDefault(); }} onclose={() => ++generation}>
  <h2 id="library-files-heading">{action === 'queue' ? tr('Delete all episode files for the selected series?') : action === 'delete' ? tr('Delete files') : tr('Rename files')}</h2>
  <p>{items.length} selected {domain === 'tv' ? 'series' : items.length === 1 ? 'movie' : 'movies'} {tr("will stay in the library. Monitoring will not change.")}</p>
  {#if action === 'rename' && renameBatches > 1}
    <p role="note">{tr('Runs in {0} sequential batches of up to {1} titles with live progress.', { 0: String(renameBatches), 1: String(LIBRARY_RENAME_CHUNK_SIZE) })}</p>
  {/if}
  <ul>{#each visibleItems as item (item.id)}<li>{item.title} {item.year ?? ''} — {item.path}</li>{/each}</ul>
  {#if previewPages > 1}
    <div class="pager">
      <button type="button" disabled={previewPage === 0} onclick={() => { previewPage = Math.max(0, previewPage - 1); }}>{tr('Previous preview page')}</button>
      <span>{tr('Showing')} {previewPage * BULK_PREVIEW_PAGE_SIZE + 1}–{Math.min((previewPage + 1) * BULK_PREVIEW_PAGE_SIZE, items.length)} {tr('of')} {items.length}</span>
      <button type="button" disabled={previewPage + 1 >= previewPages} onclick={() => { previewPage = Math.min(previewPages - 1, previewPage + 1); }}>{tr('Next preview page')}</button>
    </div>
  {/if}
  {#if writing}
    <p role="status">{status}</p>
    {#if progress && progress.totalChunks > 1}
      <progress max={progress.totalItems} value={progress.completedItems} aria-label={tr('Batch progress')}></progress>
      <button type="button" disabled={stopRequested} onclick={() => { stopRequested = true; }}>{tr('Stop after current batch')}</button>
    {/if}
  {:else if preparing}<p role="status">{tr("Checking files and recycle bin settings…")}</p>
  {:else if deletion?.ok}
    <p>{deletion.data.plan.detail}</p>
    {#if action === 'queue'}
      <p>{tr("Episode files now:")} {deletion.data.fileIds.length}{tr(". The command deletes all episode files present when it runs, including new imports. Files are permanently deleted if no recycle bin is configured then.")}</p>
    {/if}
  {:else if deletion}<p role="alert">{deletion.error}</p>
  {:else}<p>{tr("Rename all eligible files using the current naming settings? Folders will not be renamed.")}</p>{/if}
  <button disabled={writing} onclick={() => dialog.close()}>{tr("Cancel")}</button>
  {#if action === 'rename' || deletion?.ok}
    <button disabled={blocked || writing} onclick={confirm}>{action === 'queue' ? tr('Queue deletion and keep series') : deletion?.ok ? deletion.data.plan.confirm : tr('Confirm rename')}</button>
  {/if}
</dialog>

<style>
  ul { max-height: 30vh; overflow: auto; }
  .pager { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; margin-block: 0.5rem; }
</style>
