<script lang="ts">
  import PathPicker from './PathPicker.svelte';
  import { useTranslation } from './i18n';
  import { listImportFolder, matchImportFile, type ImportMatch } from './api';
  import type { FilesystemMediaFile, FilesystemMediaFiles, MediaDomain } from './api.generated';

  const tr = useTranslation();

  let { disabled, selected, choose }: {
    disabled: boolean;
    selected: ImportMatch | null;
    choose: (file: FilesystemMediaFile, match: ImportMatch) => void;
  } = $props();
  let path = $state('');
  let domain = $state<MediaDomain>('tv');
  let folder = $state<FilesystemMediaFiles | null>(null);
  let loading = $state(false), error = $state(''), offset = $state(0);
  const pageSize = 8;
  let rows = $state<{file: FilesystemMediaFile; match: Awaited<ReturnType<typeof matchImportFile>>}[]>([]);

  async function page(list: FilesystemMediaFiles, start: number) {
    loading = true;
    offset = start;
    rows = await Promise.all(list.files.slice(start, start + pageSize).map(async file => ({
      file, match: await matchImportFile(list.media_type, file.name)
    })));
    loading = false;
  }

  async function browse() {
    loading = true;
    error = '';
    folder = null;
    const result = await listImportFolder(domain, path);
    if (!result.ok) { error = result.error; loading = false; return; }
    folder = result.data;
    await page(result.data, 0);
  }
</script>

<details>
  <summary>{tr("Review a source folder")}</summary>
  <form onsubmit={event => { event.preventDefault(); void browse(); }}>
    <label>{tr("Server folder")}<input required maxlength="4096" bind:value={path} disabled={loading} /></label>
    <PathPicker label={tr('Browse server folders')} path={path} disabled={loading||disabled} choose={value=>{path=value;folder=null;error='';}} />
    <label>{tr("Match against")}<select bind:value={domain} disabled={loading}><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option></select></label>
    <button disabled={loading}>{tr("List media files")}</button>
  </form>
  {#if loading}
    <p role="status">{tr("Checking files and library matches…")}</p>
  {:else if error}
    <p role="alert">{tr(error)}</p>
  {:else if folder}
    {@const list = folder}
    <p role="status">{list.path} · {list.media_type === 'tv' ? tr('TV') : tr('Movies')} · {list.files.length} {tr("media files")}</p>
    {#if rows.length}
      <p>{tr("Use a filename match or select a different target in the library. Review the destination, quality and languages below. Preview checks whether the import is allowed.")}</p>
      <ol start={offset + 1}>
        {#each rows as {file, match} (file.path)}
          <li>
            <strong>{file.relative_path}</strong>
            {#if match.ok}
              <button disabled={disabled} onclick={() => choose(file, match.data)}>{tr("Use match:")} {match.data.label}</button>
            {:else}
              <span>{match.error}</span>
            {/if}
            {#if selected && selected.owner.domain === list.media_type && (!match.ok || selected.target.id !== match.data.target.id)}
              {@const correction = selected}
              <button disabled={disabled} onclick={() => choose(file, correction)}>{tr("Use selected:")} {correction.label}</button>
            {/if}
          </li>
        {/each}
      </ol>
      {#if offset}<button onclick={() => page(list, offset - pageSize)}>{tr("Previous files")}</button>{/if}
      {#if offset + pageSize < list.files.length}<button onclick={() => page(list, offset + pageSize)}>{tr("Next files")}</button>{/if}
    {/if}
  {/if}
</details>

<style>
  details { overflow-wrap:anywhere; }
  summary { cursor:pointer; font-weight:600; }
  form, label { display:grid; gap:.4rem; min-width:0; }
  form { margin-block:1rem; gap:.75rem; }
  input { min-width:0; }
  li { margin-block:.75rem; }
  strong { display:block; margin-bottom:.25rem; }
</style>
