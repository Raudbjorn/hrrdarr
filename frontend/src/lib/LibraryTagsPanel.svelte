<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { onDestroy, untrack } from 'svelte';
  import type { MediaDomain, LibraryItem, Tag, TagAssignmentMode } from './api.generated';
  import type { SettingsWriteState } from './api';
  import { listTags, assignLibraryTags, getLibrary } from './api';
  import { assignmentError, unknownTagWrite } from './tag-draft';
  import {
    BULK_PREVIEW_PAGE_SIZE,
    LIBRARY_TAGS_CHUNK_SIZE,
    chunkArray,
    formatBulkPartialFailure,
    runChunked,
    type BulkProgress,
  } from './bulk-runner';

  const tr = useTranslation();
  let { domain, items, selected, catalogVersion, relatedWrite, onwrite, onsaved }: {
    domain: MediaDomain;
    items: LibraryItem[];
    selected: LibraryItem | null;
    catalogVersion: number;
    relatedWrite: SettingsWriteState;
    onwrite: (scope: MediaDomain, state: SettingsWriteState) => void;
    onsaved: (items: LibraryItem[]) => void;
  } = $props();
  let catalog = $state<Tag[]>([]), targets = $state<number[]>([]), ids = $state<number[]>([]), mode = $state<TagAssignmentMode>('add');
  let loading = $state(false), busy = $state(false), uncertain = $state(false), loaded = $state(false);
  let error = $state(''), notice = $state(''), readback = $state<LibraryItem[]>([]);
  let progressText = $state(''), stopRequested = $state(false);
  let bulkProgress = $state<BulkProgress | null>(null);
  let choicePage = $state(0), assignmentPage = $state(0);
  let scope = $state<MediaDomain>('tv'), version = $state(-1), epoch = 0;
  const stale = $derived(loaded && version !== catalogVersion);
  const blocked = $derived(busy || loading || uncertain || stale || relatedWrite !== 'idle');
  $effect(() => {
    if (domain !== scope) {
      scope = domain;
      ++epoch;
      loading = false;
      loaded = false;
      catalog = [];
      targets = [];
      ids = [];
      mode = 'add';
      readback = [];
      error = '';
      notice = '';
      progressText = '';
      bulkProgress = null;
      choicePage = 0;
      assignmentPage = 0;
    }
  });
  $effect(() => {
    if (!loaded && !loading && !error && relatedWrite === 'idle') untrack(() => void reload());
  });
  onDestroy(() => { ++epoch; });

  function matchingOwners(rows: LibraryItem[], owners: number[], media: MediaDomain) {
    return Array.isArray(rows) && rows.length === owners.length &&
      owners.every(id => rows.some(item => item?.id === id && item.media_type === media && Array.isArray(item.tag_ids)));
  }

  // Keep checked titles from other pages visible and editable after their scoped readback.
  const choices = $derived([
    ...items,
    ...readback.filter(row => targets.includes(row.id) && row.media_type === domain && !items.some(item => item.id === row.id)),
  ]);
  const choicePages = $derived(Math.max(1, Math.ceil(choices.length / BULK_PREVIEW_PAGE_SIZE)));
  const activeChoicePage = $derived(Math.min(choicePage, choicePages - 1));
  const visibleChoices = $derived(
    choices.slice(activeChoicePage * BULK_PREVIEW_PAGE_SIZE, (activeChoicePage + 1) * BULK_PREVIEW_PAGE_SIZE),
  );

  let panel: HTMLElement;
  export async function useSelection(owners: number[], source: LibraryItem[]) {
    panel.focus();
    // A bulk selection can supersede the initial catalogue request before it resolves.
    if (busy || (loading && targets.length) || uncertain || relatedWrite !== 'idle') return;
    if (!owners.length || new Set(owners).size !== owners.length || owners.some(id => !source.some(item => item.id === id && item.media_type === domain))) {
      error = 'The library selection changed. Select titles again.';
      return;
    }
    if ((targets.length || ids.length) && !await confirmAction('Replace the current tag draft with the selected titles?')) return;
    targets = [...owners];
    ids = [];
    mode = 'add';
    readback = [];
    loaded = false;
    notice = '';
    choicePage = 0;
    assignmentPage = 0;
    await reload();
  }

  async function reload() {
    if (busy || relatedWrite !== 'idle') return;
    const token = ++epoch, media = domain, revision = catalogVersion, ownerIds = [...targets];
    loading = true;
    error = '';
    progressText = ownerIds.length > 25 ? `Loading tag assignments (0 of ${ownerIds.length})…` : '';
    const result = await listTags(media);
    if (token !== epoch || media !== domain) return;
    if (!result.ok) {
      loading = false;
      progressText = '';
      error = result.error;
      return;
    }
    const current: LibraryItem[] = [];
    // Read owners in bounded concurrent waves of 25 so arbitrarily large selections stay responsive.
    const waves = chunkArray(ownerIds, 25);
    for (let w = 0; w < waves.length; w++) {
      const wave = waves[w];
      const replies = await Promise.all(wave.map(id => getLibrary(media, id)));
      if (token !== epoch || media !== domain) return;
      const failure = replies.find(reply => !reply.ok);
      if (failure && !failure.ok) {
        loading = false;
        progressText = '';
        error = failure.error;
        return;
      }
      for (const reply of replies) {
        if (reply.ok) current.push(reply.data);
      }
      if (waves.length > 1) {
        progressText = `Loading tag assignments (${current.length} of ${ownerIds.length})…`;
      }
    }
    loading = false;
    progressText = '';
    if (!Array.isArray(result.data) || result.data.some(tag => tag?.media_type !== media) ||
        !matchingOwners(current, ownerIds, media)) {
      loaded = false;
      error = 'Tag assignments did not match the selected titles. Reload and review the selection.';
      return;
    }
    const changed = loaded && version !== revision;
    if (changed) ids = [];
    catalog = result.data;
    readback = current;
    loaded = true;
    version = revision;
    uncertain = false;
    onwrite(media, 'idle');
    if (current.length) onsaved(current);
    notice = changed
      ? 'Catalog changed: tag selection cleared. Choose current labels before applying.'
      : current.length
        ? 'Current assignments loaded below. Your selection is retained; review before applying.'
        : '';
  }

  async function save() {
    if (blocked || !loaded || !targets.length) return;
    error = assignmentError(ids, catalog, mode);
    if (error) return;
    busy = true;
    stopRequested = false;
    bulkProgress = null;
    notice = '';
    onwrite(domain, 'busy');
    const media = domain;
    const tagPayload = { mode, ids: [...ids] };

    if (targets.length <= LIBRARY_TAGS_CHUNK_SIZE) {
      const result = await assignLibraryTags(media, [...targets], tagPayload);
      busy = false;
      if (!result.ok) {
        error = result.error;
        uncertain = unknownTagWrite(result);
        onwrite(media, uncertain ? 'uncertain' : 'idle');
        return;
      }
      if (!matchingOwners(result.data, targets, media)) {
        error = 'The tag response did not match the selected titles.';
        uncertain = true;
        onwrite(media, 'uncertain');
        return;
      }
      readback = result.data;
      onsaved(result.data);
      onwrite(media, 'idle');
      notice = `Tags saved for ${result.data.length} library items.`;
      return;
    }

    const updatedById = new Map(readback.map(item => [item.id, item]));
    const run = await runChunked({
      items: [...targets],
      chunkSize: LIBRARY_TAGS_CHUNK_SIZE,
      isCurrent: () => media === domain,
      isCancelled: () => stopRequested,
      onProgress: next => {
        bulkProgress = next;
        progressText = `Saving tag batch ${next.activeChunk} of ${next.totalChunks} (${next.completedItems} of ${next.totalItems} items)…`;
      },
      execute: async chunk => {
        const res = await assignLibraryTags(media, chunk, tagPayload);
        if (!res.ok) {
          return { ok: false, error: res.error, uncertain: unknownTagWrite(res) };
        }
        if (!matchingOwners(res.data, chunk, media)) {
          return { ok: false, error: 'The tag response did not match the selected titles.', uncertain: true };
        }
        for (const row of res.data) updatedById.set(row.id, row);
        onsaved(res.data);
        return { ok: true, data: res.data };
      },
    });
    busy = false;
    bulkProgress = null;
    progressText = '';
    readback = [...updatedById.values()];
    if (run.uncertain) {
      uncertain = true;
      onwrite(media, 'uncertain');
      error = formatBulkPartialFailure('Saved tags for', 'library items', run);
      targets = run.remainingItems;
      return;
    }
    onwrite(media, 'idle');
    if (run.failedChunks.length || run.cancelled) {
      error = formatBulkPartialFailure('Saved tags for', 'library items', run);
      notice = run.succeededItems.length ? `Tags saved for ${run.succeededItems.length} of ${run.succeededItems.length + run.remainingItems.length} library items.` : '';
      targets = run.remainingItems;
      return;
    }
    notice = `Tags saved for ${run.succeededItems.length} library items across ${run.succeeded.length} batches.`;
  }

  // Library pages already carry assignments. Only selected owners need separate readback.
  const assignments = $derived(
    choices.filter(item => item.media_type === domain && Array.isArray(item.tag_ids) && (!targets.length || targets.includes(item.id))),
  );
  const assignmentPages = $derived(Math.max(1, Math.ceil(assignments.length / BULK_PREVIEW_PAGE_SIZE)));
  const activeAssignmentPage = $derived(Math.min(assignmentPage, assignmentPages - 1));
  const visibleAssignments = $derived(
    assignments.slice(activeAssignmentPage * BULK_PREVIEW_PAGE_SIZE, (activeAssignmentPage + 1) * BULK_PREVIEW_PAGE_SIZE),
  );
  const labels = (item: LibraryItem) =>
    item.tag_ids.map(id => catalog.find(tag => tag.id === id)?.label ?? `Unknown tag ${id}`).join(', ') || 'No tags';
</script>
<section bind:this={panel} tabindex="-1" aria-label={tr("Library tags")}>
  <h2>{tr("Library tags")}</h2><p>{tr("Choose titles or use any library selection, then add, remove or replace their tags. Large selections execute in batches of up to 100 items while preserving other library settings.")}</p>
  {#if error}<p role="alert">{tr(error)}</p>{/if}{#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if uncertain}<p role="alert">Assignment outcome unknown. Reload tags and assignments before another write.</p>{/if}
  {#if stale}<p role="alert">{tr("Tag catalog changed. Reload tags and review your selection before applying.")}</p>{/if}
  {#if relatedWrite !== 'idle'}<p role="status">{tr("Finish or reconcile the tag settings write before assigning tags.")}</p>{/if}
  <button disabled={busy || loading || relatedWrite !== 'idle'} onclick={reload}>{tr("Reload tags and assignments")}</button>
  {#if loading}<p role="status">{progressText || tr("Loading tags and assignments…")}</p>{/if}
  {#if busy}
    <p role="status">{progressText || tr("Saving tag assignments…")}</p>
    {#if bulkProgress && bulkProgress.totalChunks > 1}
      <progress max={bulkProgress.totalItems} value={bulkProgress.completedItems} aria-label={tr('Tag batch progress')}></progress>
      <button type="button" disabled={stopRequested} onclick={() => { stopRequested = true; }}>{tr('Stop after current batch')}</button>
    {/if}
  {/if}
  <fieldset disabled={blocked}><legend>{tr("Library owners")}</legend>
    {#if selected}<button type="button" onclick={() => { targets = [selected!.id]; readback = [selected!]; }}>{tr("Use selected library item")}</button>{/if}
    {#each visibleChoices as item (item.id)}<label><input type="checkbox" value={item.id} bind:group={targets} />{item.title} ({item.id})</label>{/each}
    {#if choicePages > 1}
      <div class="pager">
        <button type="button" disabled={activeChoicePage === 0} onclick={() => { choicePage = Math.max(0, activeChoicePage - 1); }}>{tr('Previous owners')}</button>
        <span>{tr('Page')} {activeChoicePage + 1} {tr('of')} {choicePages} ({choices.length} {tr('titles')})</span>
        <button type="button" disabled={activeChoicePage + 1 >= choicePages} onclick={() => { choicePage = Math.min(choicePages - 1, activeChoicePage + 1); }}>{tr('Next owners')}</button>
      </div>
    {/if}
    <p>{targets.length} selected</p><button type="button" onclick={() => { targets = []; readback = []; }}>{tr("Clear owner selection")}</button>
  </fieldset>
  <form onsubmit={event => { event.preventDefault(); void save(); }}><fieldset disabled={blocked || !loaded}><legend>{tr("Tag assignment")}</legend><label>{tr("Tag action")}<select bind:value={mode}><option value="add">{tr("Add tags")}</option><option value="remove">{tr("Remove tags")}</option><option value="replace">{tr("Replace all tags")}</option></select></label>
    {#each catalog as tag (tag.id)}<label><input type="checkbox" value={tag.id} bind:group={ids} />{tag.label}</label>{:else}{#if loaded && !loading && !error && !stale}<p>{tr("No tags. Create tags in Tags settings.")}</p>{/if}{/each}
    {#if mode === 'replace' && !ids.length}<p>{tr("Applying this empty selection intentionally removes all tags from the selected owners.")}</p>{/if}
    <button disabled={!targets.length}>{tr("Apply tags")}</button></fieldset></form>
  {#if loaded && assignments.length}
    <section aria-label={tr("Current tag assignments")}>
      <h3>{tr("Current assignments")}</h3>
      <ul>{#each visibleAssignments as item (item.id)}<li>{item.title}: {labels(item)}</li>{/each}</ul>
      {#if assignmentPages > 1}
        <div class="pager">
          <button type="button" disabled={activeAssignmentPage === 0} onclick={() => { assignmentPage = Math.max(0, activeAssignmentPage - 1); }}>{tr('Previous assignments')}</button>
          <span>{tr('Page')} {activeAssignmentPage + 1} {tr('of')} {assignmentPages}</span>
          <button type="button" disabled={activeAssignmentPage + 1 >= assignmentPages} onclick={() => { assignmentPage = Math.min(assignmentPages - 1, activeAssignmentPage + 1); }}>{tr('Next assignments')}</button>
        </div>
      {/if}
    </section>
  {/if}
</section>

<style>
  .pager { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; margin-block: 0.5rem; }
</style>
