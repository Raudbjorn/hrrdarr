<script lang="ts">
  import { useTranslation } from './i18n';
  import {onDestroy} from 'svelte';
  import {queueSeriesFileDeletion} from './api';
  import type {LibraryItem, MediaDomain} from './api.generated';
  import {deleteSelection, prepareDeletion, selectionRename} from './library-files';
  import {runRename, summarize} from './rename-state';

  const tr = useTranslation();

  let {domain, items, disabled, onwrite, onchanged}: {
    domain: MediaDomain; items: LibraryItem[]; disabled: boolean;
    onwrite: (busy:boolean) => void;
    onchanged: (event:{domain:MediaDomain; owners:number[]}) => void;
  } = $props();
  let dialog: HTMLDialogElement;
  let action = $state<'rename' | 'delete' | 'queue'>('rename');
  let preparing = $state(false), writing = $state(false);
  let deletion = $state.raw<Awaited<ReturnType<typeof prepareDeletion>>>();
  let status = $state(''), error = $state('');
  let generation = 0;
  onDestroy(() => { ++generation; });
  const ids = $derived(items.map(item => item.id));
  const blocked = $derived(disabled || !ids.length || items.some(item => item.media_type !== domain));

  async function review(choice: typeof action) {
    if (blocked || writing) return;
    const token = ++generation;
    error = status = '';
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
    const scope = {domain, owners:ids};
    writing = true;
    onwrite(true);
    try {
      if (action === 'queue') {
        status = 'Queuing file deletion…';
        const result = await queueSeriesFileDeletion({series_ids:ids});
        status = result.ok ? `Deletion requested for ${ids.length} series. Refresh after the commands finish.` : '';
        if (!result.ok) error = result.error;
      } else if (deletion?.ok) {
        status = 'Deleting files…';
        const result = await deleteSelection(deletion.data, current);
        status = result.ok ? result.data : '';
        if (!result.ok) error = result.error;
      } else {
        status = 'Submitting rename…';
        const result = await runRename(selectionRename(domain, ids), command => {
          status = `Rename ${command.status} (${command.id})`;
        }, current);
        status = result.ok ? summarize(result.detail) : '';
        if (!result.ok) error = result.commandId ? `${result.error} (command ${result.commandId})` : result.error;
      }
    } finally {
      writing = false;
      onwrite(false);
      dialog.close();
      onchanged(scope);
    }
  }
</script>

<button disabled={blocked || ids.length > 50} onclick={() => review('rename')}>{tr("Rename files")}</button>
{#if ids.length > 50}<p>{tr("Select up to 50 titles to rename files.")}</p>{/if}
<button disabled={blocked} onclick={() => review('delete')}>{tr("Delete files")}</button>
{#if domain === 'tv'}
  <button disabled={blocked} onclick={() => review('queue')}>{tr("Queue deletion of all series files")}</button>
{/if}
{#if !writing && status}<p role="status">{status}</p>{/if}
{#if error}<p role="alert">{tr(error)}</p>{/if}
<dialog bind:this={dialog} aria-labelledby="library-files-heading" oncancel={event => {if (writing) event.preventDefault();}} onclose={() => ++generation}>
  <h2 id="library-files-heading">{action === 'queue' ? tr('Delete all episode files for the selected series?') : action === 'delete' ? tr('Delete files') : tr('Rename files')}</h2>
  <p>{items.length} selected {domain === 'tv' ? 'series' : items.length === 1 ? 'movie' : 'movies'} {tr("will stay in the library. Monitoring will not change.")}</p>
  <ul>{#each items as item (item.id)}<li>{item.title} {item.year ?? ''} — {item.path}</li>{/each}</ul>
  {#if writing}<p role="status">{status}</p>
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
