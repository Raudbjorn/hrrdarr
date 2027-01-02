<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import PathPicker from './PathPicker.svelte';
  import { useTranslation } from './i18n';
  import type { ApiPage, Direction, Mapping, MappingInput, MediaDomain, Resolution } from './api.generated';
  import {
    createMapping,
    deleteMapping,
    fetchMapping,
    fetchMappings,
    lookupMapping,
    previewMapping,
    updateMapping,
    type SettingsWriteState,
  } from './api';

  const tr = useTranslation();

  let { locked, onwrite }: { locked: boolean; onwrite: (state: SettingsWriteState) => void } = $props();
  let domain = $state<MediaDomain>('tv');
  let rows = $state<ApiPage<Mapping> | null>(null);
  let selected = $state<Mapping | null>(null);
  let host = $state(''),
    remote = $state(''),
    local = $state('');
  let testPath = $state(''),
    direction = $state<Direction>('remote_to_local');
  let preview = $state<Resolution | null>(null);
  let notice = $state(''),
    error = $state(''),
    busy = $state(false),
    writing = $state(false);
  let uncertain = $state<'save' | 'delete' | null>(null);
  const dirty = $derived(
    host !== (selected?.host ?? '') ||
      remote !== (selected?.remote_path ?? '') ||
      local !== (selected?.local_path ?? ''),
  );
  const disabled = $derived(busy || writing || locked || !!uncertain);
  const library = $derived(domain === 'tv' ? 'TV' : 'movie');
  $effect(() => onwrite(writing ? 'busy' : uncertain ? 'uncertain' : 'idle'));

  function fill(row: Mapping | null) {
    selected = row;
    host = row?.host ?? '';
    remote = row?.remote_path ?? '';
    local = row?.local_path ?? '';
    testPath = direction === 'remote_to_local' ? remote : local;
    preview = null;
    notice = error = '';
  }
  async function discard() {
    return !dirty || await confirmAction(`Discard your unsaved ${library} mapping changes?`);
  }
  async function read(offset = 0): Promise<boolean> {
    busy = true;
    error = '';
    const result = await fetchMappings(domain, offset);
    busy = false;
    if (!result.ok) {
      error = 'Could not load mappings. ' + result.error;
      return false;
    }
    if (!result.data.items.length && offset > 0) return read(0);
    rows = result.data;
    return true;
  }
  async function switchDomain(next: MediaDomain) {
    if (disabled || next === domain || !await discard()) return;
    domain = next;
    rows = null;
    fill(null);
    await read();
  }
  function message(code: string | undefined, fallback: string) {
    switch (code) {
      case 'mapping_conflict':
        return 'The remote or local directory is already mapped on this host, or the mapping changed. Refresh mappings and review the saved paths.';
      case 'mapping_local_directory_unavailable':
        return 'The local folder must exist and be accessible to hrrdarr.';
      case 'invalid_mapping_request':
        return 'Enter a client host and a path.';
      case 'invalid_mapping_host':
        return 'Enter the client host without a scheme, port or path.';
      case 'invalid_mapping_remote_path':
        return 'Enter the remote directory as an absolute path, such as /downloads, C:\\Downloads or \\\\server\\share.';
      case 'invalid_mapping_local_path':
        return 'Enter the local directory as an absolute path outside system folders.';
      case 'mapping_local_directory_protected':
        return "The local folder cannot be hrrdarr's data folder or be inside a library folder or recycle bin. Choose the folder where completed downloads arrive.";
      default:
        return fallback;
    }
  }
  async function change(remove = false) {
    if (disabled || !rows || (!remove && !dirty)) return;
    const row = selected;
    if (
      remove &&
      (!row ||
        dirty ||
        !await confirmAction(
          `Remove ${library} mapping ${row.id} for ${row.host}? Downloads using it may need review. Media files stay in place.`,
        ))
    )
      return;
    busy = writing = true;
    notice = error = '';
    preview = null;
    // Host names never contain spaces; paths can.
    if (!remove) host = host.trim();
    const input: MappingInput = { host, remote_path: remote, local_path: local };
    const result =
      remove && row
        ? await deleteMapping(row)
        : row
          ? await updateMapping(domain, row.id, { ...input, revision: row.revision })
          : await createMapping(domain, input);
    if (result.ok) {
      fill(result.data || null);
      notice = remove ? 'Mapping removed.' : 'Mapping saved.';
      await read(rows.offset);
    } else {
      if (!result.status || result.status >= 500 || result.status === 408)
        uncertain = remove ? 'delete' : 'save';
      error = message(result.code, result.error);
    }
    busy = writing = false;
  }
  async function check() {
    if (!uncertain || busy) return;
    busy = true;
    error = '';
    try {
      const result =
        uncertain === 'delete' && selected
          ? await fetchMapping(domain, selected.id)
          : await lookupMapping(domain, { host, remote_path: remote, local_path: local });
      if (!result.ok && result.code !== 'mapping_not_found' && result.status !== 400) {
        error = result.error;
        return;
      }
      const current = result.ok ? result.data : null;
      if (!(await read(rows?.offset ?? 0))) return;
      if (uncertain === 'delete' && !result.ok && result.code === 'mapping_not_found') {
        fill(null);
        notice = 'The mapping is absent.';
      } else if (
        uncertain === 'save' && current && current.media_type === domain &&
        (!selected || (current.id === selected.id && current.revision === selected.revision + 1))
      ) {
        fill(current);
        notice = 'Matching saved mapping loaded.';
      } else {
        notice = 'Could not confirm the requested change. Review the saved mappings before trying again.';
      }
      uncertain = null;
    } finally {
      busy = false;
    }
  }
  async function resolve() {
    if (disabled) return;
    busy = true;
    notice = error = '';
    preview = null;
    const result = await previewMapping(domain, { host, path: testPath, direction });
    busy = false;
    if (result.ok) preview = result.data;
    else error = message(result.code, result.error);
  }
</script>

<svelte:window onbeforeunload={event=>{if(dirty||writing||uncertain){event.preventDefault();event.returnValue='';}}} />

<details id="remote-path-mappings" class="surface" ontoggle={event=>{if(event.currentTarget.open&&!rows&&!busy)void read();}}>
  <summary>{tr("Remote path mappings")}{uncertain?' · Check pending change':dirty?' · Unsaved changes':''}</summary>
  <section aria-label={tr("Remote path mappings")}>
    <p>Map the download client's directory to the folder hrrdarr can read. Loopback clients can use readable local paths directly. Other hosts require a mapping. Saving a mapping retries the imports that were blocked for lack of one. Each mapping applies to all clients on that host in the selected library.</p>
    {#if error}<p role="alert">{tr(error)}</p>{/if}
    {#if notice}<p role="status">{tr(notice)}</p>{/if}
    {#if busy}<p role="status">{tr("Checking mappings…")}</p>{/if}
    {#if uncertain}
      <p role="alert">Mapping outcome unknown. Check the saved settings before another change.</p>
      <button disabled={busy} onclick={check}>{tr("Check mapping outcome")}</button>
    {/if}
    <fieldset disabled={disabled}>
      <legend>Mapping library</legend>
      <div class="actions">
        <button aria-pressed={domain==='tv'} onclick={()=>switchDomain('tv')}>{tr("TV mappings")}</button>
        <button aria-pressed={domain==='movies'} onclick={()=>switchDomain('movies')}>{tr("Movie mappings")}</button>
        <button onclick={()=>read(rows?.offset)}>{tr("Refresh mappings")}</button>
      </div>
      {#if rows}
        {#if !rows.total}<p>{tr("No saved mappings for")} {domain==='tv'?tr('TV'):'movies'}.</p>{/if}
        {#each rows.items as row (row.id)}
          <p><button onclick={async ()=>{if(await discard())fill(row);}}>{tr("Edit mapping")} {row.id}</button> {row.host} · {row.remote_path} → {row.local_path} {tr("· Revision")} {row.revision}</p>
        {/each}
        {#if rows.offset || rows.total>rows.limit}
          <button disabled={!rows.offset} onclick={()=>read(Math.max(0,rows!.offset-rows!.limit))}>{tr("Previous mappings")}</button>
          <button disabled={rows.offset+rows.limit>=rows.total} onclick={()=>read(rows!.offset+rows!.limit)}>{tr("Next mappings")}</button>
        {/if}
        <form onsubmit={event=>{event.preventDefault();void change();}}>
          <h3>{selected?`Edit ${library} mapping ${selected.id} · Revision ${selected.revision}`:`New ${library} mapping`}</h3>
          <label>{tr("Client host")}<input required placeholder={tr("downloads.example")} bind:value={host} oninput={()=>preview=null}/></label>
          <label>{tr("Remote directory")}<input required placeholder="/downloads" bind:value={remote}/></label>
          <label>{tr("Local directory")}<input required placeholder="/mnt/downloads" bind:value={local}/></label>
          <PathPicker label={tr('Browse local folders')} path={local} choose={value=>{local=value;preview=null;}} />
          <div class="actions">
            <button aria-keyshortcuts="Control+s Meta+s" class="primary" disabled={!dirty}>{tr("Save mapping")}</button>
            <button type="button" onclick={async ()=>{if(await discard())fill(null);}}>{tr("New mapping")}</button>
            {#if selected}<button type="button" disabled={dirty} onclick={()=>change(true)}>{tr("Remove mapping")}</button>{/if}
          </div>
        </form>
        <h3>{tr("Test saved mappings")}</h3>
        <p>{tr("Uses the client host above and saved settings. This checks path translation only.")}</p>
        <label>{tr("Translation direction")}<select bind:value={direction} onchange={()=>preview=null}><option value="remote_to_local">{tr("Remote to local")}</option><option value="local_to_remote">Local to remote</option></select></label>
        <label>{tr("Test path")}<input bind:value={testPath} oninput={()=>preview=null}/></label>
        <button disabled={!host||!testPath} onclick={resolve}>{tr("Preview translation")}</button>
        {#if preview}<p role="status">{preview.mapping_id?'Mapping '+preview.mapping_id+' · '+preview.output:tr('No saved mapping matches this path.')}</p>{/if}
      {/if}
    </fieldset>
  </section>
</details>

<style>
  summary {cursor:pointer;font-weight:600}
  fieldset {min-width:0}
  p {overflow-wrap:anywhere}
  label {display:grid;gap:.25rem;margin-block:.75rem}
  input,select {min-width:0;width:100%;box-sizing:border-box}
</style>
