<script lang="ts">
  import type { ApiPage, Direction, Mapping, MappingInput, MediaDomain, Resolution } from './api.generated';
  import {
    createMapping,
    deleteMapping,
    fetchMapping,
    fetchMappings,
    previewMapping,
    updateMapping,
    type SettingsWriteState,
  } from './api';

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
  function discard() {
    return !dirty || window.confirm('Discard your unsaved mapping changes?');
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
    if (disabled || next === domain || !discard()) return;
    domain = next;
    rows = null;
    fill(null);
    await read();
  }
  function message(code: string | undefined, fallback: string) {
    switch (code) {
      case 'mapping_conflict':
        return 'Duplicate remote path or outdated revision. Refresh mappings and select the current row.';
      case 'mapping_local_directory_unavailable':
        return 'The local folder must exist and be accessible to hrrdarr.';
      case 'invalid_mapping_request':
        return 'Enter a client host without a scheme or port and absolute paths.';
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
        !window.confirm(
          'Remove this mapping? Downloads using it may need review. Media files stay in place.',
        ))
    )
      return;
    busy = writing = true;
    notice = error = '';
    preview = null;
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
      let id = selected?.id;
      // A newly created row may be on a later page. Resolve its remote path
      // with the server's matching rules, then read the actual saved record.
      if (!id) {
        const result = await previewMapping(domain, { host, path: remote, direction: 'remote_to_local' });
        // A rejected host or path cannot be used as a readback key. Keep
        // the draft for correction once the saved list can be reviewed.
        if (!result.ok && result.code !== 'invalid_mapping_request') {
          error = result.error;
          return;
        }
        id = result.ok ? (result.data.mapping_id ?? undefined) : undefined;
      }
      const result = id ? await fetchMapping(domain, id) : null;
      if (result && !result.ok && result.status !== 404) {
        error = result.error;
        return;
      }
      const current = result?.ok ? result.data : null;
      const matches =
        current && current.host === host && current.remote_path === remote && current.local_path === local;
      if (!(await read(rows?.offset ?? 0))) return;
      if (uncertain === 'delete' && !current) {
        fill(null);
        notice = 'The mapping is absent.';
      } else if (uncertain === 'save' && matches) {
        fill(current);
        notice = 'Matching saved mapping loaded.';
      } else {
        notice = 'No exact match for the requested change. Review the saved mappings before trying again.';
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

<details class="surface" ontoggle={event=>{if(event.currentTarget.open&&!rows&&!busy)void read();}}>
  <summary>Remote path mappings{uncertain?' · Check pending change':dirty?' · Unsaved changes':''}</summary>
  <section aria-label="Remote path mappings">
    <p>Map the download client's directory to the folder hrrdarr can read. If both use the same path, enter it twice. Each mapping applies to all clients on that host in the selected library.</p>
    {#if error}<p role="alert">{error}</p>{/if}
    {#if notice}<p role="status">{notice}</p>{/if}
    {#if busy}<p role="status">Checking mappings…</p>{/if}
    {#if uncertain}
      <p role="alert">Mapping outcome unknown. Check the saved settings before another change.</p>
      <button disabled={busy} onclick={check}>Check mapping outcome</button>
    {/if}
    <fieldset disabled={disabled}>
      <legend>Mapping library</legend>
      <div class="actions">
        <button aria-pressed={domain==='tv'} onclick={()=>switchDomain('tv')}>TV mappings</button>
        <button aria-pressed={domain==='movies'} onclick={()=>switchDomain('movies')}>Movie mappings</button>
        <button onclick={()=>read(rows?.offset)}>Refresh mappings</button>
      </div>
      {#if rows}
        {#if !rows.total}<p>No saved mappings for {domain==='tv'?'TV':'movies'}.</p>{/if}
        {#each rows.items as row (row.id)}
          <p><button onclick={()=>{if(discard())fill(row);}}>Edit mapping {row.id}</button> {row.host} · {row.remote_path} → {row.local_path} · Revision {row.revision}</p>
        {/each}
        {#if rows.offset || rows.total>rows.limit}
          <button disabled={!rows.offset} onclick={()=>read(Math.max(0,rows!.offset-rows!.limit))}>Previous mappings</button>
          <button disabled={rows.offset+rows.limit>=rows.total} onclick={()=>read(rows!.offset+rows!.limit)}>Next mappings</button>
        {/if}
        <form onsubmit={event=>{event.preventDefault();void change();}}>
          <h3>{selected?'Edit mapping '+selected.id+' · Revision '+selected.revision:'New mapping'}</h3>
          <label>Client host<input required placeholder="downloads.example" bind:value={host} oninput={()=>preview=null}/></label>
          <label>Remote directory<input required placeholder="/downloads" bind:value={remote}/></label>
          <label>Local directory<input required placeholder="/mnt/downloads" bind:value={local}/></label>
          <div class="actions">
            <button class="primary" disabled={!dirty}>Save mapping</button>
            <button type="button" onclick={()=>{if(discard())fill(null);}}>New mapping</button>
            {#if selected}<button type="button" disabled={dirty} onclick={()=>change(true)}>Remove mapping</button>{/if}
          </div>
        </form>
        <h3>Test saved mappings</h3>
        <p>Uses the client host above and saved settings. This checks path translation only.</p>
        <label>Translation direction<select bind:value={direction} onchange={()=>preview=null}><option value="remote_to_local">Remote to local</option><option value="local_to_remote">Local to remote</option></select></label>
        <label>Test path<input bind:value={testPath} oninput={()=>preview=null}/></label>
        <button disabled={!host||!testPath} onclick={resolve}>Preview translation</button>
        {#if preview}<p role="status">{preview.mapping_id?'Mapping '+preview.mapping_id+' · '+preview.output:'No saved mapping matches this path.'}</p>{/if}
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
