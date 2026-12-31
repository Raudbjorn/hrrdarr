<script lang="ts">
  import { useTranslation } from './i18n';
  import type {FileDeletionMode, LibraryItem, MediaDomain} from './api.generated';
  import {getRecycleBin, removeLibrary} from './api';
  import {MAX_DELETE_FILES} from './recycle-bin-draft';

  const tr = useTranslation();

  let {domain, locked, onwrite, onremoved}: {
    domain: MediaDomain; locked: boolean; onwrite: (writing: boolean) => void;
    onremoved: (count: number) => void;
  } = $props();
  let dialog: HTMLDialogElement;
  let titles = $state.raw<LibraryItem[]>([]);
  let mode = $state<FileDeletionMode | 'keep'>('keep');
  let bin = $state<string | null | undefined>();
  let exclude = $state(false), writing = $state(false), error = $state(''), binError = $state('');
  const files = $derived(titles.reduce((sum, item) => sum + item.statistics.file_count, 0));
  const canExclude = $derived(titles.every(item => domain === 'tv' ? item.tvdb_id : item.tmdb_id));

  export async function choose(items: LibraryItem[]) {
    if (locked || writing || !items.length) return;
    titles = [...items];
    const snapshot = titles;
    mode = 'keep'; exclude = false; bin = undefined; binError = ''; error = '';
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
    onwrite(true);
    const result = await removeLibrary(domain, titles, mode, exclude);
    writing = false;
    onwrite(false);
    if (!result.ok) {
      error = result.error + (mode === 'keep' ? ' Reload before retrying.' : ' Some files may already have been removed. Check the library and file history before retrying.');
      return;
    }
    dialog.close();
    onremoved(titles.length);
  }
</script>

<dialog bind:this={dialog} aria-labelledby="removal-heading" oncancel={event => {if (writing) event.preventDefault();}}>
  <h2 id="removal-heading">{tr("Remove from library")}</h2>
  <p>{tr("Remove")} {titles.length} {domain === 'tv' ? 'series' : titles.length === 1 ? 'movie' : 'movies'} {tr("and their library settings?")}</p>
  <ul>{#each titles as item (item.id)}<li><strong>{item.title}</strong> {item.year ?? ''}<br/>{item.path}</li>{/each}</ul>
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
  {#if writing}<p role="status">{tr("Removing from library…")}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  <button disabled={writing} onclick={() => dialog.close()}>{error ? tr('Close') : tr('Cancel')}</button>
  <button disabled={locked || writing || !!error} onclick={confirm}>
    {mode === 'keep' ? tr('Remove and keep files') : mode === 'recycle' ? tr('Remove and recycle files') : 'Remove and permanently delete files'}
  </button>
</dialog>

<style>
  dialog { max-width: min(36rem, 92vw); color: inherit; background: var(--surface, Canvas); overflow-wrap: anywhere; }
  ul { max-height: 30vh; overflow: auto; }
  label { display: block; margin: .6rem 0; }
  fieldset { margin-bottom: 1rem; }
  dialog::backdrop { background: #0008; }
</style>
