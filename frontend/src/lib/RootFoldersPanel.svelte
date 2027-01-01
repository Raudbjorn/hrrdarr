<script lang="ts">
  import PathPicker from './PathPicker.svelte';
  import { useTranslation } from './i18n';
  import { onMount } from 'svelte';
  import type { ApiPage, MediaDomain, RootFolder, RootUsage } from './api.generated';
  import { createRootFolder, deleteRootFolder, listRootFolders, rootUsage } from './api';
  import { formatBytes } from './backup-view';
  import { confirmation } from './confirmation';
  import { confirmNewRoot, removalEffects } from './root-usage';
  import { uncertainFailure } from './write-readback';

  const tr = useTranslation();

  const domains: { key: MediaDomain; label: string; placeholder: string }[] = [
    { key: 'tv', label: 'TV', placeholder: '/library/tv' },
    { key: 'movies', label: 'Movie', placeholder: '/library/movies' },
  ];
  type Removal = { root: RootFolder; usage: RootUsage | null; error: string };
  type Section = {
    page: ApiPage<RootFolder> | null; path: string; loading: boolean; saving: boolean;
    error: string; notice: string; removal: Removal | null;
  };
  const empty = (): Section => ({ page: null, path: '', loading: false, saving: false, error: '', notice: '', removal: null });
  const sections: Record<MediaDomain, Section> = $state({ tv: empty(), movies: empty() });
  let alive = true;

  const describe = (root: RootFolder) => {
    switch (root.observation) {
      case 'available': return root.writable ? 'Accessible, writable' : 'Accessible, read-only';
      case 'inaccessible': return 'Not accessible';
      case 'timeout': return 'Unknown: the check timed out';
      case 'busy': return 'Unknown: other checks are running';
      case 'limited': return 'Accessible, too many entries to count';
    }
  };
  const size = (bytes: number | null) => bytes === null ? 'Unknown' : formatBytes(bytes);

  async function load(domain: MediaDomain, offset = sections[domain].page?.offset ?? 0): Promise<boolean> {
    const section = sections[domain];
    if (section.loading) return false;
    section.loading = true;
    section.error = '';
    let result = await listRootFolders(domain, offset);
    // Removing the last row of the last page leaves that page empty.
    if (alive && result.ok && offset && !result.data.items.length) result = await listRootFolders(domain, 0);
    if (!alive) return false;
    section.loading = false;
    if (result.ok) section.page = result.data;
    else section.error = `Root folders could not be read: ${result.error}`;
    return result.ok;
  }

  /** Reads the list again after a write whose answer was lost; the list shows what happened. */
  async function settle(domain: MediaDomain, error: string) {
    if (await load(domain)) sections[domain].error = `${error} The list below shows what is saved now.`;
  }

  async function add(domain: MediaDomain) {
    const section = sections[domain], path = section.path.trim();
    if (section.saving || !path) return;
    section.saving = true;
    section.error = section.notice = '';
    section.removal = null;
    const wanted = await confirmNewRoot(domain, path);
    const result = wanted && alive ? await createRootFolder(domain, path) : null;
    if (!alive) return;
    section.saving = false;
    if (!result) return;
    if (!result.ok) {
      if (uncertainFailure(result)) await settle(domain, result.error);
      else section.error = result.error;
      return;
    }
    section.path = '';
    const total = section.page?.total ?? 0, limit = section.page?.limit ?? 50;
    if (await load(domain, Math.floor(total / limit) * limit)) section.notice = `Added ${result.data.path}.`;
  }

  async function ask(domain: MediaDomain, root: RootFolder) {
    const section = sections[domain];
    section.error = section.notice = '';
    section.removal = { root, usage: null, error: '' };
    const usage = await rootUsage(domain, root.path);
    if (!alive || section.removal?.root.id !== root.id) return;
    section.removal = usage.ok ? { root, usage: usage.data, error: '' } : { root, usage: null, error: usage.error };
  }

  async function remove(domain: MediaDomain) {
    const section = sections[domain], removal = section.removal;
    if (!removal || section.saving) return;
    section.saving = true;
    const result = await deleteRootFolder(domain, removal.root.id);
    if (!alive) return;
    section.saving = false;
    section.removal = null;
    if (!result.ok) return settle(domain, result.error);
    if (await load(domain)) section.notice = `Removed ${removal.root.path}. Its files were not touched.`;
  }

  onMount(() => {
    for (const { key } of domains) void load(key);
    return () => { alive = false; };
  });
</script>

<h2>{tr("Root folders")}</h2>
<p>{tr("New titles get their own folder inside a root folder.")}</p>
{#each domains as { key, label, placeholder } (key)}
  {@const section = sections[key]}
  <section aria-label={tr('{0} root folders', { 0: label })} aria-busy={section.loading || section.saving}>
    <h3>{label} {tr("root folders")}</h3>
    {#if section.error}<p role="alert">{section.error}</p>{/if}
    {#if section.notice}<p role="status">{section.notice}</p>{/if}
    {#if section.loading && !section.page}<p role="status">{tr("Reading root folders…")}</p>{/if}
    {#if section.page}
      {#if !section.page.total}<p>{tr("No root folders yet.")}</p>{/if}
      <ul>
        {#each section.page.items as root (root.id)}
          <li>
            <strong>{root.path}</strong>
            <dl>
              <div><dt>{tr("Status")}</dt><dd class:problem={root.accessible === false || root.writable === false}>{describe(root)}</dd></div>
              <div><dt>{tr("Free space")}</dt><dd>{size(root.free_space)} of {size(root.total_space)}</dd></div>
              <div><dt>{tr("Unmapped folders")}</dt><dd>{root.unmapped_folders?.length ?? tr('Unknown')}</dd></div>
            </dl>
            <button type="button" disabled={section.saving || section.loading} aria-label={tr('Remove {0}', { 0: root.path })} onclick={() => ask(key, root)}>{tr("Remove")}</button>
            {#if section.removal?.root.id === root.id}
              {@const removal = section.removal}
              <div class="confirm" role="group" aria-label={tr('Confirm removing {0}', { 0: root.path })} {@attach confirmation(() => { if (!section.saving) section.removal = null; })}>
                <p>{tr("Remove this root folder from hrrdarr? Files and library titles are not touched.")}</p>
                {#if removal.usage}
                  {#each removalEffects(removal.usage) as effect}<p>{effect}</p>{/each}
                {:else if removal.error}<p role="alert">{tr("Could not check what uses this folder:")} {removal.error}</p>
                {:else}<p role="status">{tr("Checking what uses this folder…")}</p>{/if}
                <div class="actions">
                  <button type="button" disabled={section.saving} onclick={() => section.removal = null}>{tr("Keep root folder")}</button>
                  <button type="button" disabled={section.saving || !removal.usage && !removal.error} onclick={() => remove(key)}>{tr("Remove root folder")}</button>
                </div>
              </div>
            {/if}
          </li>
        {/each}
      </ul>
      {#if section.page.total > section.page.limit}
        {@const { offset, limit, total } = section.page}
        <nav class="actions" aria-label={tr('{0} root folder pages', { 0: label })}>
          <button type="button" disabled={section.loading || !offset} onclick={() => load(key, Math.max(0, offset - limit))}>{tr("Previous")}</button>
          <button type="button" disabled={section.loading || offset + limit >= total} onclick={() => load(key, offset + limit)}>{tr("Next")}</button>
        </nav>
      {/if}
    {/if}
    <form class="actions" onsubmit={event => { event.preventDefault(); void add(key); }}>
      <label>{tr("Add a")} {label === 'TV' ? tr('TV') : 'movie'} {tr("root folder")}<input bind:value={section.path} required maxlength="4096" {placeholder} autocomplete="off" spellcheck="false" disabled={section.saving} /></label>
      <PathPicker label={tr('Browse root folders')} path={section.path} disabled={section.saving||section.loading} choose={value=>{section.path=value;}} />
      <button disabled={section.saving || section.loading}>{section.saving && !section.removal ? tr('Checking folder…') : tr('Add root folder')}</button>
      <button type="button" disabled={section.saving || section.loading} onclick={() => load(key)}>{tr("Check again")}</button>
    </form>
  </section>
{/each}

<style>
  section{margin-top:1rem}
  ul{list-style:none;padding:0;margin:0;display:grid;gap:.75rem}
  li{padding:.75rem;border:1px solid var(--line, #cbd5de);border-radius:.35rem;min-width:0}
  strong{overflow-wrap:anywhere}
  dl{display:flex;flex-wrap:wrap;gap:.25rem 1.5rem;margin:.5rem 0}
  dl div{display:flex;gap:.4rem}
  dt{color:var(--muted, #455f72)}
  dd{margin:0}
  .problem,[role="alert"]{color:var(--danger, #9b271e)}
  .confirm{margin-top:.75rem}
  .actions{display:flex;flex-wrap:wrap;gap:.75rem;align-items:end;margin-top:.75rem}
  label{flex:1 1 18rem;min-width:0}
  input{width:100%;box-sizing:border-box}
</style>
