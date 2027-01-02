<script lang="ts">
  import PathPicker from './PathPicker.svelte';
  import { useTranslation } from './i18n';
  import { formatInstant } from './instant';
  import type { MediaDomain } from './api.generated';
  import { normalizeFolderPath, type SavedImportFolders } from './interactive-import-state';

  const tr = useTranslation();

  let {
    domain,
    allowDomainSwitch = true,
    folderPath = $bindable(''),
    folders,
    loading = false,
    error = '',
    onDomainChange,
    onOpenFolder,
    onToggleFavorite,
    onRemoveRecent,
  }: {
    domain: MediaDomain;
    allowDomainSwitch?: boolean;
    folderPath: string;
    folders: SavedImportFolders;
    loading?: boolean;
    error?: string;
    onDomainChange: (next: MediaDomain) => void;
    onOpenFolder: (path: string) => void;
    onToggleFavorite: (path: string) => void;
    onRemoveRecent: (path: string) => void;
  } = $props();

  const normalized = $derived(normalizeFolderPath(folderPath));
  const currentFavorite = $derived(!!normalized && folders.favorites.includes(normalized));

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!folderPath.trim() || loading) return;
    onOpenFolder(folderPath.trim());
  }
</script>

<div class="folder-stage">
  {#if allowDomainSwitch}
    <div class="domain-bar" role="group" aria-label={tr('Interactive import media type')}>
      <button type="button" aria-pressed={domain === 'tv'} disabled={loading} onclick={() => onDomainChange('tv')}>
        {tr('TV')}
      </button>
      <button type="button" aria-pressed={domain === 'movies'} disabled={loading} onclick={() => onDomainChange('movies')}>
        {tr('Movies')}
      </button>
    </div>
  {/if}

  <form class="folder-form" onsubmit={submit}>
    <label for="interactive-import-folder-input">{tr('Folder path')}</label>
    <div class="path-controls">
      <input
        id="interactive-import-folder-input"
        type="text"
        maxlength="4096"
        required
        disabled={loading}
        bind:value={folderPath}
        placeholder="/downloads/completed"
      />
      <PathPicker
        label={tr('Browse server folders')}
        path={folderPath}
        disabled={loading}
        choose={value => { folderPath = value; }}
      />
      <button
        type="button"
        disabled={loading || !normalized}
        aria-pressed={currentFavorite}
        onclick={() => normalized && onToggleFavorite(normalized)}
      >
        {currentFavorite ? tr('Remove favorite') : tr('Favorite folder')}
      </button>
    </div>
    <div class="actions">
      <button type="submit" class="primary" disabled={loading || !folderPath.trim()}>
        {loading ? tr('Scanning folder…') : tr('Interactive Import')}
      </button>
    </div>
  </form>

  {#if error}<p role="alert" class="error">{error}</p>{/if}

  <section aria-labelledby="favorite-folders-heading" class="folder-list-section">
    <h3 id="favorite-folders-heading">{tr('Favorite folders')}</h3>
    {#if folders.favorites.length}
      <ul class="folder-list" aria-label={tr('Favorite folders')}>
        {#each folders.favorites as path (path)}
          <li>
            <span class="folder-path">{path}</span>
            <div class="row-actions">
              <button type="button" disabled={loading} onclick={() => onOpenFolder(path)}>
                {tr('Open')} {path}
              </button>
              <button type="button" disabled={loading} onclick={() => onToggleFavorite(path)}>
                {tr('Remove favorite')} {path}
              </button>
            </div>
          </li>
        {/each}
      </ul>
    {:else}
      <p class="muted">{tr('No favorite folders yet. Favorite a folder to keep quick access here.')}</p>
    {/if}
  </section>

  <section aria-labelledby="recent-folders-heading" class="folder-list-section">
    <h3 id="recent-folders-heading">{tr('Recent folders')}</h3>
    {#if folders.recent.length}
      <ul class="folder-list" aria-label={tr('Recent folders')}>
        {#each folders.recent as item (item.path)}
          {@const starred = folders.favorites.includes(item.path)}
          <li>
            <div>
              <span class="folder-path">{item.path}</span>
              <small class="muted">{tr('Last used')} {formatInstant(item.lastUsed)}</small>
            </div>
            <div class="row-actions">
              <button type="button" disabled={loading} onclick={() => onOpenFolder(item.path)}>
                {tr('Open')} {item.path}
              </button>
              <button type="button" disabled={loading} aria-pressed={starred} onclick={() => onToggleFavorite(item.path)}>
                {starred ? tr('Unfavorite') : tr('Favorite')} {item.path}
              </button>
              <button type="button" disabled={loading} onclick={() => onRemoveRecent(item.path)}>
                {tr('Remove recent')} {item.path}
              </button>
            </div>
          </li>
        {/each}
      </ul>
    {:else}
      <p class="muted">{tr('No recent folders yet.')}</p>
    {/if}
  </section>
</div>

<style>
  .folder-stage { display: grid; gap: 1rem; }
  .domain-bar { display: flex; gap: .5rem; }
  .folder-form { display: grid; gap: .6rem; margin: 0; max-width: none; }
  .path-controls { display: flex; flex-wrap: wrap; gap: .5rem; align-items: center; }
  .path-controls input { flex: 1 1 18rem; min-width: 0; }
  .folder-list-section { border-top: 1px solid var(--line, #dce3e9); padding-top: .75rem; }
  .folder-list-section h3 { margin: 0 0 .5rem; font-size: 1rem; }
  .folder-list { list-style: none; padding: 0; margin: 0; display: grid; gap: .5rem; }
  .folder-list li { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: .5rem; padding: .5rem .65rem; border: 1px solid var(--line, #dce3e9); border-radius: .35rem; background: var(--panel, #f8fafc); color: var(--ink, inherit); }
  .folder-path { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: .9rem; overflow-wrap: anywhere; display: block; }
  .row-actions { display: flex; flex-wrap: wrap; gap: .4rem; }
</style>
