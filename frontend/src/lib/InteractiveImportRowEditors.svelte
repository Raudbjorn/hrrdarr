<script lang="ts">
  import { useTranslation } from './i18n';
  import type { Episode, LibraryItem, MediaDomain } from './api.generated';
  import type { FileMetadataCatalogs } from './file-metadata-draft';
  import {
    formatBitmaskLabels,
    formatChoiceSummary,
    formatEpisodeSelection,
    isRowLocked,
    rowValidationErrors,
    type InteractiveImportRow,
  } from './interactive-import-state';

  const tr = useTranslation();

  let {
    domain,
    row,
    libraryItems,
    seasons,
    episodes,
    catalogs,
    disabled = false,
    onToggleSelect,
    onPickOwner,
    onPickSeason,
    onUpdate,
  }: {
    domain: MediaDomain;
    row: InteractiveImportRow;
    libraryItems: readonly LibraryItem[];
    seasons: readonly number[];
    episodes: readonly Episode[];
    catalogs: FileMetadataCatalogs | null;
    disabled?: boolean;
    onToggleSelect: (checked: boolean) => void;
    onPickOwner: (ownerId: number | null) => void;
    onPickSeason: (season: number | null) => void;
    onUpdate: (patch: Partial<InteractiveImportRow>) => void;
  } = $props();

  const fileLabel = $derived(row.file.relative_path);
  const errors = $derived(rowValidationErrors(domain, row));
  const rowDisabled = $derived(disabled || isRowLocked(row.status));
  const seasonEpisodes = $derived(
    row.season === null ? [] : episodes.filter(ep => ep.season === row.season),
  );

  function toggleEpisode(episodeId: number, checked: boolean) {
    const next = checked
      ? [...new Set([...row.episodeIds, episodeId])].sort((a, b) => a - b)
      : row.episodeIds.filter(id => id !== episodeId);
    onUpdate({ episodeIds: next });
  }

  function toggleLanguage(langId: number, checked: boolean) {
    const next = checked
      ? [...new Set([...row.languageIds, langId])]
      : row.languageIds.filter(id => id !== langId);
    onUpdate({ languageIds: next });
  }

  function toggleFlag(bit: number, checked: boolean) {
    const next = checked ? (row.indexerFlags | bit) : (row.indexerFlags & ~bit);
    onUpdate({ indexerFlags: next });
  }
</script>

<tr class:row-failed={row.status === 'failed' || row.status === 'recovery'} class:row-done={row.status === 'queued' || row.status === 'imported'}>
  <td>
    <label class="select-cell">
      <input
        type="checkbox"
        aria-label={tr('Select {0}', { 0: fileLabel })}
        checked={row.selected}
        disabled={rowDisabled}
        onchange={e => onToggleSelect(e.currentTarget.checked)}
      />
    </label>
  </td>
  <td class="file-col">
    <strong>{fileLabel}</strong>
    {#if row.matchNote}<small class="muted">{row.matchNote}</small>{/if}
    {#if row.ownerPath}
      <label class="replace-toggle">
        <input
          type="checkbox"
          checked={row.replaceExisting}
          disabled={rowDisabled}
          aria-label={tr('Replace existing for {0}', { 0: fileLabel })}
          onchange={e => onUpdate({ replaceExisting: e.currentTarget.checked })}
        />
        <span>{tr('Replace existing')}</span>
      </label>
    {/if}
  </td>
  <td>
    <select
      aria-label={domain === 'tv' ? tr('Series for {0}', { 0: fileLabel }) : tr('Movie for {0}', { 0: fileLabel })}
      value={row.ownerId === null ? '' : String(row.ownerId)}
      disabled={rowDisabled}
      onchange={e => onPickOwner(e.currentTarget.value ? Number(e.currentTarget.value) : null)}
    >
      <option value="">{domain === 'tv' ? tr('Select series') : tr('Select movie')}</option>
      {#if row.ownerId !== null && !libraryItems.some(item => item.id === row.ownerId)}
        <option value={String(row.ownerId)}>{row.ownerTitle || `#${row.ownerId}`}</option>
      {/if}
      {#each libraryItems as item (item.id)}
        <option value={String(item.id)}>{item.title}{item.year ? ` (${item.year})` : ''}</option>
      {/each}
    </select>
  </td>
  {#if domain === 'tv'}
    <td>
      <select
        aria-label={tr('Season for {0}', { 0: fileLabel })}
        value={row.season === null ? '' : String(row.season)}
        disabled={rowDisabled || row.ownerId === null}
        onchange={e => onPickSeason(e.currentTarget.value === '' ? null : Number(e.currentTarget.value))}
      >
        <option value="">{tr('Season')}</option>
        {#each seasons as num (num)}
          <option value={String(num)}>{num === 0 ? tr('Specials') : `Season ${num}`}</option>
        {/each}
      </select>
    </td>
    <td>
      <details class="picker-menu">
        <summary aria-label={tr('Episodes for {0}', { 0: fileLabel })}>
          {formatEpisodeSelection(seasonEpisodes, row.episodeIds)}
        </summary>
        <div class="picker-list" role="group" aria-label={tr('Episode choices for {0}', { 0: fileLabel })}>
          {#each seasonEpisodes as ep (ep.id)}
            <label class="picker-option">
              <input
                type="checkbox"
                checked={row.episodeIds.includes(ep.id)}
                disabled={rowDisabled}
                onchange={e => toggleEpisode(ep.id, e.currentTarget.checked)}
              />
              <span>S{String(ep.season).padStart(2, '0')}E{String(ep.number).padStart(2, '0')} · {ep.title}</span>
            </label>
          {:else}
            <p class="muted">{row.season === null ? tr('Choose a season first.') : tr('No episodes loaded.')}</p>
          {/each}
        </div>
      </details>
    </td>
  {/if}
  <td>
    <select
      aria-label={tr('Quality for {0}', { 0: fileLabel })}
      value={row.qualityId === null ? '' : String(row.qualityId)}
      disabled={rowDisabled}
      onchange={e => onUpdate({ qualityId: e.currentTarget.value === '' ? null : Number(e.currentTarget.value) })}
    >
      <option value="">{tr('Auto-detect')}</option>
      {#each catalogs?.qualities ?? [] as item (item.value)}
        <option value={String(item.value)}>{item.label}</option>
      {/each}
    </select>
  </td>
  <td>
    <details class="picker-menu">
      <summary aria-label={tr('Languages for {0}', { 0: fileLabel })}>
        {formatChoiceSummary(row.languageIds, catalogs?.languages ?? [], tr('Auto-detect'))}
      </summary>
      <div class="picker-list" role="group" aria-label={tr('Language choices for {0}', { 0: fileLabel })}>
        {#each catalogs?.languages ?? [] as lang (lang.value)}
          <label class="picker-option">
            <input
              type="checkbox"
              checked={row.languageIds.includes(lang.value)}
              disabled={rowDisabled}
              onchange={e => toggleLanguage(lang.value, e.currentTarget.checked)}
            />
            <span>{lang.label}</span>
          </label>
        {/each}
      </div>
    </details>
  </td>
  <td>
    <input
      type="text"
      maxlength="128"
      aria-label={tr('Release group for {0}', { 0: fileLabel })}
      value={row.releaseGroup}
      disabled={rowDisabled}
      placeholder={tr('Group')}
      oninput={e => onUpdate({ releaseGroup: e.currentTarget.value })}
    />
  </td>
  <td>
    <details class="picker-menu">
      <summary aria-label={tr('Indexer flags for {0}', { 0: fileLabel })}>
        {formatBitmaskLabels(row.indexerFlags, catalogs?.indexer_flags ?? [], tr('None'))}
      </summary>
      <div class="picker-list" role="group" aria-label={tr('Indexer flag choices for {0}', { 0: fileLabel })}>
        {#each catalogs?.indexer_flags ?? [] as flag (flag.value)}
          <label class="picker-option">
            <input
              type="checkbox"
              checked={(row.indexerFlags & flag.value) !== 0}
              disabled={rowDisabled}
              onchange={e => toggleFlag(flag.value, e.currentTarget.checked)}
            />
            <span>{flag.label}</span>
          </label>
        {/each}
      </div>
    </details>
  </td>
  {#if domain === 'tv'}
    <td>
      <select
        aria-label={tr('Release type for {0}', { 0: fileLabel })}
        value={row.releaseType === null ? '' : String(row.releaseType)}
        disabled={rowDisabled}
        onchange={e => onUpdate({ releaseType: e.currentTarget.value === '' ? null : Number(e.currentTarget.value) })}
      >
        <option value="">{tr('Auto')}</option>
        {#each catalogs?.release_types ?? [] as rt (rt.value)}
          <option value={String(rt.value)}>{rt.label}</option>
        {/each}
      </select>
    </td>
  {/if}
  <td class="status-col">
    {#if row.status === 'queued' || row.status === 'imported'}
      <span class="badge ok">{row.status === 'imported' ? tr('Imported') : tr('Queued')}</span>
      {#if row.statusMessage}<small>{row.statusMessage}</small>{/if}
    {:else if row.status === 'uncertain'}
      <span class="badge warn">{tr('Check status')}</span>
      {#if row.statusMessage}<small role="alert">{row.statusMessage}</small>{/if}
    {:else if row.status === 'recovery'}
      <span class="badge err">{tr('Needs recovery')}</span>
      {#if row.statusMessage}<small role="alert">{row.statusMessage}</small>{/if}
    {:else if row.status === 'failed'}
      <span class="badge err">{tr('Failed')}</span>
      {#if row.statusMessage}<small role="alert">{row.statusMessage}</small>{/if}
    {:else if errors.length}
      <details class="reject-menu">
        <summary class="badge warn">{errors.length} {errors.length === 1 ? tr('issue') : tr('issues')}</summary>
        <ul>{#each errors as msg (msg)}<li>{msg}</li>{/each}</ul>
      </details>
    {:else}
      <span class="badge ok">{tr('Ready')}</span>
    {/if}
  </td>
</tr>

<style>
  td { padding: .45rem .4rem; border-bottom: 1px solid var(--line, #dce3e9); vertical-align: top; }
  .select-cell { display: grid; place-items: center; min-width: 2rem; min-height: 2rem; }
  .file-col { min-width: 12rem; max-width: 20rem; overflow-wrap: anywhere; }
  .file-col small { display: block; margin-top: .2rem; font-size: .82rem; }
  .replace-toggle { display: inline-flex; align-items: center; gap: .35rem; margin-top: .35rem; font-size: .82rem; font-weight: 500; }
  .replace-toggle input { width: 1rem; height: 1rem; }
  select, input[type="text"] { min-width: 7rem; padding: .35rem .45rem; font-size: .88rem; }
  .picker-menu { position: relative; min-width: 8rem; }
  .picker-menu summary { cursor: pointer; padding: .35rem .45rem; border: 1px solid var(--line, #8e9faa); border-radius: 4px; background: var(--panel, #fff); color: var(--ink, inherit); font-size: .85rem; font-weight: 500; min-height: 2rem; }
  .picker-list { position: relative; margin-top: .25rem; padding: .4rem; border: 1px solid var(--line, #cbd5de); border-radius: 4px; background: var(--panel, #fff); color: var(--ink, inherit); max-height: 11rem; overflow-y: auto; display: grid; gap: .25rem; min-width: 12rem; }
  .picker-option { display: flex; align-items: center; gap: .35rem; font-size: .84rem; font-weight: 400; min-height: 1.65rem; }
  .picker-option input { width: 1rem; height: 1rem; flex: none; }
  .status-col { min-width: 7rem; }
  .badge { display: inline-block; padding: .15rem .45rem; border-radius: .3rem; font-size: .8rem; font-weight: 600; }
  .badge.ok { background: #e6f4ea; color: #135c2c; border: 1px solid #a8dab5; }
  .badge.warn { background: #fef4e2; color: #7a4b00; border: 1px solid #e7c27d; cursor: pointer; }
  .badge.err { background: #fdecee; color: #8c1d2c; border: 1px solid #e5a3ac; }
  .reject-menu ul { margin: .35rem 0 0; padding: .35rem .45rem .35rem 1.2rem; font-size: .82rem; color: #7a4b00; background: #fef4e2; border-radius: .25rem; }
  .row-failed td:first-child { border-left: 3px solid var(--danger, #a12637); }
  .row-done td:first-child { border-left: 3px solid #135c2c; }
</style>
