<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { confirmation } from './confirmation';
  import { onDestroy, untrack } from 'svelte';
  import ExtraFilesPanel from './ExtraFilesPanel.svelte';
  import type { ApiPage, MediaDomain } from './api.generated';
  import type { FileScenePatch, MediaFileResource, SeriesFileDeleteCommand, SettingsWriteState } from './api';
  import { listMediaFiles, getMediaFile, readMediaFiles, updateMediaFile, editMediaFiles, listQualityDefinitions, getCustomFormatSchema, getRecycleBin, deleteMediaFile, deleteMediaFiles, createSeriesFileDeleteCommand, getSeriesFileDeleteCommand } from './api';
  import { deletionOwnerMatches, deletionPlan, describeDeletionFailure, describeDeletions, MAX_DELETE_FILES, type DeletionPlan } from './recycle-bin-draft';
  import { emptyFileMetadataDraft, fileMetadataCatalogs, buildFileMetadataPatch, validateFileReadback, mixedFileValue, fileValueLabel, type FileMetadataCatalogs } from './file-metadata-draft';

  const tr = useTranslation();

  type Owner = { domain: MediaDomain; id: number; title: string };
  type Action = 'keep' | 'clear' | 'set';
  type Field = 'quality' | 'languages' | 'release_group' | 'scene_name' | 'edition' | 'indexer_flags' | 'release_type';
  let { target, active = true, relatedWrite = 'idle', discardVersion = 0, refreshVersion = 0, onwrite = () => {}, ondirty = () => {}, onsaved = () => {}, ondeleted = () => {} }: {
    target: Owner | null; active?: boolean; relatedWrite?: SettingsWriteState; discardVersion?: number; refreshVersion?: number;
    onwrite?: (state: SettingsWriteState) => void; ondirty?: (dirty: boolean) => void;
    onsaved?: (target: { domain: MediaDomain; id: number }) => void;
    ondeleted?: (target: { domain: MediaDomain; id: number }) => void;
  } = $props();

  const freshActions = (): Record<Field, Action> => ({ quality: 'keep', languages: 'keep', release_group: 'keep', scene_name: 'keep', edition: 'keep', indexer_flags: 'keep', release_type: 'keep' });
  let owner = $state<Owner | null>(null), page = $state<ApiPage<MediaFileResource> | null>(null), catalogs = $state<FileMetadataCatalogs | null>(null);
  let offset = $state(0), selected = $state<number[]>([]), editing = $state<MediaFileResource[]>([]), inspected = $state<MediaFileResource | null>(null);
  let actions = $state(freshActions()), qualityId = $state(''), revisionMode = $state<'unknown' | 'known'>('unknown');
  let revisionVersion = $state(''), revisionReal = $state(''), repack = $state(false);
  let languageIds = $state<number[]>([]), group = $state(''), sceneName = $state(''), edition = $state(''), flags = $state<number[]>([]), releaseType = $state('');
  let loading = $state(false), busy = $state(false), uncertain = $state(false), error = $state(''), notice = $state(''), contextError = $state('');
  let attempted = $state<{ ids: number[]; patch: FileScenePatch } | null>(null), reconciled = $state(false);
  let seenRefresh = $state(0);
  // Deletion: confirmation is bound to the owner whose files were prepared.
  let confirming = $state<{ owner: Owner; ids: number[]; paths: string[]; opener: HTMLButtonElement; plan: DeletionPlan } | null>(null), deleting = $state(false), preparing = $state(false);
  let confirmingSeriesDelete = $state<{ owner: Owner; mode: 'recycle' | 'permanent'; total: number; opener: HTMLButtonElement } | null>(null);
  let seriesDeleteCommand = $state<SeriesFileDeleteCommand | null>(null), seriesDeleteBusy = $state(false);
  let seriesDeleteTimer: ReturnType<typeof setTimeout> | undefined;
  const stale = $derived(refreshVersion !== seenRefresh);
  let alive = true, epoch = 0, seenDiscard = -1, wasActive = false;
  const dirty = $derived(Object.values(actions).some(action => action !== 'keep'));
  const locked = $derived(loading || busy || uncertain || deleting || preparing || !!confirming || !!confirmingSeriesDelete || seriesDeleteBusy || relatedWrite !== 'idle' || !active || !!contextError);
  const fields = $derived<{ key: Field; label: string }[]>([
    { key: 'quality', label: 'Quality' }, { key: 'languages', label: 'Languages' },
    { key: 'release_group', label: 'Release group' }, { key: 'scene_name', label: 'Scene name' }, { key: 'indexer_flags', label: 'Indexer flags' },
    ...(owner?.domain === 'tv' ? [{ key: 'release_type' as const, label: 'Release type' }] : [{ key: 'edition' as const, label: 'Edition' }]),
  ]);
  $effect(() => onwrite(busy || deleting || preparing || confirming || confirmingSeriesDelete || seriesDeleteBusy ? 'busy' : uncertain ? 'uncertain' : 'idle'));
  $effect(() => ondirty(dirty));
  $effect(() => {
    if (stale && owner && same(owner, target) && active && !editing.length && !dirty && !loading && !busy && !uncertain && relatedWrite === 'idle' && !error)
      untrack(() => { void load(); });
  });
  const same = (a: Owner | null, b: Owner | null) => !!a && !!b && a.domain === b.domain && a.id === b.id;
  function current(token: number, captured: Owner) { return alive && token === epoch && same(owner, captured); }
  function clearDraft() {
    editing = []; actions = freshActions(); attempted = null; reconciled = false;
    qualityId = ''; revisionMode = 'unknown'; revisionVersion = ''; revisionReal = ''; repack = false;
    languageIds = []; group = ''; sceneName = ''; edition = ''; flags = []; releaseType = '';
  }
  async function discard(): Promise<boolean> { return !dirty || await confirmAction('Discard unsaved file metadata changes?'); }

  // Parent admission owns changing the library selection. Null during a parent refresh is not a reset.
  $effect(() => {
    const next = target, shown = active, version = discardVersion;
    untrack(() => {
      if (next && !same(owner, next)) {
        if (busy || uncertain || preparing || confirming || deleting || (dirty && version === seenDiscard)) {
          contextError = preparing || confirming || deleting
            ? 'Finish or cancel the pending deletion before changing its library owner.'
            : 'Finish or reconcile the retained file edit before changing its library owner.';
          return;
        }
        ++epoch; clearTimeout(seriesDeleteTimer); ++seriesDeletePollGen; owner = { ...next }; offset = 0; page = null; catalogs = null; selected = []; inspected = null;
        loading = false; preparing = false; confirming = null; confirmingSeriesDelete = null; seriesDeleteCommand = null; seriesDeleteBusy = false; clearDraft(); error = ''; notice = ''; contextError = ''; seenDiscard = version;
        wasActive = shown; if (shown) void load(); return;
      }
      if (next && same(owner, next)) { owner = { ...next }; contextError = ''; }
      if (version !== seenDiscard && !busy && !uncertain) { seenDiscard = version; clearDraft(); selected = []; }
      if (shown && !wasActive && owner && !dirty && !busy && !uncertain) void load();
      wasActive = shown;
    });
  });

  let pollError = $state('');
  function checkedPage(captured: Owner, data: ApiPage<MediaFileResource>) {
    const items = data?.items;
    if (!Array.isArray(items) || items.length > 25 || data.offset !== offset || data.limit !== 25 || !Number.isSafeInteger(data.total) || data.total < items.length) {
      return { ok: false as const, error: 'File listing returned an invalid page. Reload before editing.' };
    }
    return items.length ? validateFileReadback(captured.domain, captured.id, items.map(item => item.id), items) : { ok: true as const, data: [] as MediaFileResource[] };
  }
  // Replace the visible page only. The editor owns its original file snapshot until save or discard.
  export async function pollFiles() {
    if (!owner || !page || locked || stale) return false;
    const captured = { ...owner }, token = epoch;
    const files = await listMediaFiles(captured.domain, captured.id, offset);
    if (!current(token, captured) || locked || stale) return false;
    if (!files.ok) { pollError = files.error; return false; }
    const checked = checkedPage(captured, files.data);
    if (!checked.ok) { pollError = checked.error; return false; }
    pollError = '';
    const next = { ...files.data, items: checked.data };
    if (JSON.stringify(page) === JSON.stringify(next)) return false;
    page = next;
    selected = selected.filter(id => checked.data.some(file => file.id === id));
    return true;
  }
  async function load() {
    if (!owner || loading || busy || uncertain || relatedWrite !== 'idle' || !active) return;
    const captured = { ...owner }, token = ++epoch, revision = refreshVersion; loading = true; error = '';
    const [files, definitions, schema] = await Promise.all([listMediaFiles(captured.domain, captured.id, offset), listQualityDefinitions(captured.domain), getCustomFormatSchema(captured.domain)]);
    if (!current(token, captured)) return;
    loading = false;
    if (!files.ok || !definitions.ok || !schema.ok) {
      error = [files, definitions, schema].flatMap(result => result.ok ? [] : [result.error]).join(' '); catalogs = null; return;
    }
    const choices = fileMetadataCatalogs(captured.domain, definitions.data, schema.data);
    const checked = checkedPage(captured, files.data);
    pollError = '';
    if (!choices.ok || !checked.ok) { error = !choices.ok ? choices.error : !checked.ok ? checked.error : ''; catalogs = null; return; }
    catalogs = choices.data; page = { ...files.data, items: checked.data }; seenRefresh = revision;
    selected = selected.filter(id => checked.data.some(file => file.id === id));
    if (inspected) {
      const id = inspected.id;
      inspected = null;
      if (checked.data.some(file => file.id === id)) await inspect(id);
    }
  }
  async function inspect(id: number) {
    if (!owner || locked) return;
    const captured = { ...owner }, token = ++epoch;
    loading = true; error = ''; inspected = null;
    const detail = await getMediaFile(captured.domain, id);
    if (!current(token, captured)) return;
    loading = false;
    const result = detail.ok ? validateFileReadback(captured.domain, captured.id, [id], [detail.data]) : detail;
    if (!result.ok) { error = result.error; return; }
    inspected = result.data[0];
  }
  async function refresh() {
    if (uncertain) { await reconcile(); return; }
    if (locked || !await discard()) return;
    clearDraft(); await load();
  }
  async function changePage(next: number) {
    if (locked || !await discard()) return;
    clearDraft(); selected = []; inspected = null; offset = next; await load();
  }
  async function begin(files: MediaFileResource[]) {
    if (locked || !catalogs || !files.length || !await discard()) return;
    clearDraft(); editing = structuredClone($state.snapshot(files)); error = ''; notice = '';
    // Single-file values are convenience prefills only: every field still starts at Keep unchanged.
    if (files.length === 1) {
      const file = files[0]; qualityId = file.quality ? String(file.quality.quality_id) : '';
      if (file.quality?.revision) { revisionMode = 'known'; revisionVersion = String(file.quality.revision.version); revisionReal = String(file.quality.revision.real); repack = file.quality.revision.is_repack; }
      languageIds = [...(file.languages ?? [])]; group = file.release_group ?? ''; sceneName = file.scene_name ?? '';
      edition = 'edition' in file ? file.edition ?? '' : '';
      releaseType = 'release_type' in file && file.release_type !== null ? String(file.release_type) : '';
      flags = catalogs.indexer_flags.filter(choice => ((file.indexer_flags ?? 0) & choice.value) !== 0).map(choice => choice.value);
    }
  }
  function draftPatch() {
    const draft = emptyFileMetadataDraft();
    const number = (text: string) => text.trim() === '' ? NaN : Number(text);
    const values = {
      quality: { quality_id: number(qualityId), revision: revisionMode === 'unknown' ? null : { version: number(revisionVersion), real: number(revisionReal), is_repack: repack } },
      languages: [...languageIds], release_group: group, scene_name: sceneName, edition,
      indexer_flags: flags.reduce((mask, flag) => mask | flag, 0), release_type: number(releaseType),
    };
    draft.quality = actions.quality === 'set' ? { action: 'set', value: values.quality } : { action: actions.quality };
    draft.languages = actions.languages === 'set' ? { action: 'set', value: values.languages } : { action: actions.languages };
    draft.release_group = actions.release_group === 'set' ? { action: 'set', value: group } : { action: actions.release_group };
    draft.scene_name = actions.scene_name === 'set' ? { action: 'set', value: sceneName } : { action: actions.scene_name };
    draft.indexer_flags = actions.indexer_flags === 'set' ? { action: 'set', value: values.indexer_flags } : { action: actions.indexer_flags };
    if (owner?.domain === 'movies') draft.edition = actions.edition === 'set' ? { action: 'set', value: edition } : { action: actions.edition };
    else draft.release_type = actions.release_type === 'set' ? { action: 'set', value: values.release_type } : { action: actions.release_type };
    return buildFileMetadataPatch(owner!.domain, draft, catalogs!);
  }
  function merge(files: MediaFileResource[]) {
    if (page) page = { ...page, items: page.items.map(file => files.find(saved => saved.id === file.id) ?? file) };
    if (inspected && files.some(file => file.id === inspected?.id)) inspected = null;
  }
  async function save() {
    if (!owner || !catalogs || locked || !editing.length || !dirty || reconciled) return;
    const patch = draftPatch(); if (!patch.ok) { error = patch.error; return; }
    const captured = { ...owner }, token = ++epoch, ids = editing.map(file => file.id);
    attempted = { ids: [...ids], patch: structuredClone(patch.data) }; busy = true; error = ''; notice = '';
    const result = ids.length === 1 ? await updateMediaFile(captured.domain, ids[0], patch.data) : await editMediaFiles(captured.domain, ids, patch.data);
    if (!current(token, captured)) return;
    if (!result.ok) {
      error = result.error; uncertain = result.status === undefined || result.status >= 500; busy = false; return;
    }
    const response = validateFileReadback(captured.domain, captured.id, ids, ids.length === 1 ? [result.data] : result.data);
    if (!response.ok) { error = response.error; uncertain = true; busy = false; return; }
    // A successful mutation payload does not replace the explicit read of every attempted ID.
    const readback = await readMediaFiles(captured.domain, captured.id, ids);
    if (!current(token, captured)) return;
    busy = false;
    if (!readback.ok) { error = `Metadata was saved, but complete readback failed. ${readback.error}`; uncertain = true; return; }
    merge(readback.data); clearDraft(); notice = `Saved and read back metadata for ${ids.length} file${ids.length === 1 ? '' : 's'}.`; onsaved(captured);
  }
  async function reconcile() {
    if (!owner || !attempted || busy || loading || relatedWrite !== 'idle' || !active) return;
    const captured = { ...owner }, token = ++epoch; busy = true; error = '';
    const result = await readMediaFiles(captured.domain, captured.id, attempted.ids);
    if (!current(token, captured)) return;
    busy = false;
    if (!result.ok) { error = result.error; return; }
    merge(result.data); uncertain = false; reconciled = true;
    notice = 'Every attempted file was read back. Compare the current values below with your retained edit, then finish this review before editing again. Readback does not identify which writer made a change.';
    onsaved(captured);
  }
  function finishReview() {
    if (locked || !reconciled) return;
    clearDraft(); notice = 'Current metadata retained. Select files to start a new edit.';
  }
  async function closeEdit() { if (!locked && await discard()) { clearDraft(); error = ''; } }
  async function askDelete(opener: HTMLButtonElement, files: MediaFileResource[]) {
    if (!owner || locked || editing.length || !files.length || files.length > MAX_DELETE_FILES) return;
    const captured = { ...owner }, token = ++epoch; preparing = true; error = ''; notice = '';
    const settings = await getRecycleBin(captured.domain);
    preparing = false;
    if (!current(token, captured)) return;
    if (!settings.ok) { error = `Recycle bin settings could not be read, so nothing will be deleted. ${settings.error}`; return; }
    if (settings.data.media_type !== captured.domain) { error = 'Recycle bin settings did not match this media type; nothing will be deleted.'; return; }
    const ids = files.map(file => file.id);
    confirming = { opener, owner: captured, ids, paths: files.map(file => file.path), plan: deletionPlan(settings.data, ids) };
  }
  function cancelDelete() { if (!deleting) { confirming = null; notice = 'Deletion cancelled; nothing was changed.'; } }
  async function confirmDelete() {
    if (!owner || !confirming || deleting) return;
    const request = confirming;
    if (!deletionOwnerMatches(request.owner, owner)) {
      confirming = null;
      error = 'The library item changed while the deletion was pending; nothing was deleted.';
      return;
    }
    const captured = { ...request.owner }, token = ++epoch; deleting = true; error = '';
    const result = request.ids.length === 1
      ? await deleteMediaFile(captured.domain, request.ids[0], request.plan.mode)
      : await deleteMediaFiles(captured.domain, request.ids, request.plan.mode);
    if (!current(token, captured)) { deleting = false; confirming = null; return; }
    deleting = false; confirming = null;
    if (!result.ok) {
      const failure = describeDeletionFailure(result); error = failure.message;
      // Partial or uncertain outcomes: reload so the listing reflects what was actually deleted.
      if (failure.reload || request.ids.length > 1) { selected = []; inspected = null; ondeleted(captured); await load(); }
      return;
    }
    const count = request.ids.length;
    notice = describeDeletions('deletions' in result.data ? result.data.deletions : [result.data]);
    selected = selected.filter(id => !request.ids.includes(id));
    if (inspected && request.ids.includes(inspected.id)) inspected = null;
    if (page && page.items.length === count && offset > 0 && page.items.every(file => request.ids.includes(file.id))) offset = Math.max(0, offset - 25);
    ondeleted(captured);
    const kept = notice;
    await load();
    if (current(epoch, captured) && !error) notice = kept;
  }
  async function askDeleteAllSeriesFiles(opener: HTMLButtonElement) {
    if (!owner || owner.domain !== 'tv' || locked || editing.length || !page || page.total === 0) return;
    const captured = { ...owner }, token = ++epoch, total = page.total;
    preparing = true; error = ''; notice = '';
    const settings = await getRecycleBin('tv');
    preparing = false;
    if (!current(token, captured)) return;
    if (!settings.ok) { error = `Recycle bin settings could not be read, so series files will not be deleted. ${settings.error}`; return; }
    if (settings.data.media_type !== 'tv') { error = 'Recycle bin settings did not match TV; nothing will be deleted.'; return; }
    const mode = deletionPlan(settings.data, [1]).mode;
    confirmingSeriesDelete = { owner: captured, mode, total, opener };
  }
  function cancelSeriesDelete() {
    if (!seriesDeleteBusy) { confirmingSeriesDelete = null; notice = 'Series file deletion cancelled; nothing was changed.'; }
  }
  let seriesDeletePollGen = 0;
  async function pollSeriesDelete(commandId: string, captured: Owner, token: number) {
    clearTimeout(seriesDeleteTimer);
    const pollGen = ++seriesDeletePollGen;
    const result = await getSeriesFileDeleteCommand(commandId);
    if (!current(token, captured) || pollGen !== seriesDeletePollGen) return;
    if (!result.ok) { error = `Could not check series file deletion status: ${result.error}`; return; }
    seriesDeleteCommand = result.data;
    if (['queued', 'running', 'retry_wait'].includes(result.data.status)) {
      clearTimeout(seriesDeleteTimer);
      seriesDeleteTimer = setTimeout(() => { void pollSeriesDelete(commandId, captured, token); }, 1500);
      return;
    }
    if (result.data.status === 'succeeded') {
      notice = `Deleted ${result.data.files_deleted} series ${result.data.files_deleted === 1 ? 'file' : 'files'}. Series, seasons and episodes were kept.`;
      selected = []; inspected = null; offset = 0;
      ondeleted(captured);
      await load();
      if (current(epoch, captured) && !error) notice = `Deleted ${result.data.files_deleted} series ${result.data.files_deleted === 1 ? 'file' : 'files'}. Series, seasons and episodes were kept.`;
    } else {
      notice = '';
      error = `Series file deletion ${result.data.status}${result.data.error_code ? ` (${result.data.error_code})` : ''}.`;
    }
  }
  async function confirmDeleteAllSeriesFiles() {
    const request = confirmingSeriesDelete;
    if (!owner || !request || seriesDeleteBusy) return;
    if (!deletionOwnerMatches(request.owner, owner)) {
      confirmingSeriesDelete = null;
      error = 'The library item changed while the series file deletion was pending; nothing was deleted.';
      return;
    }
    const captured = { ...request.owner }, token = ++epoch;
    clearTimeout(seriesDeleteTimer); ++seriesDeletePollGen;
    seriesDeleteBusy = true; error = ''; notice = '';
    const result = await createSeriesFileDeleteCommand({ series_id: captured.id, priority: 'normal' });
    if (!current(token, captured)) { seriesDeleteBusy = false; confirmingSeriesDelete = null; return; }
    seriesDeleteBusy = false; confirmingSeriesDelete = null;
    if (!result.ok) {
      error = `Series file deletion could not be queued: ${result.error}`;
      return;
    }
    seriesDeleteCommand = result.data;
    if (['queued', 'running', 'retry_wait'].includes(result.data.status)) {
      notice = `Series file deletion ${result.data.status} (command ${result.data.id}).`;
      clearTimeout(seriesDeleteTimer);
      seriesDeleteTimer = setTimeout(() => { void pollSeriesDelete(result.data.id, captured, token); }, 1000);
    } else if (result.data.status === 'succeeded') {
      notice = `Deleted ${result.data.files_deleted} series ${result.data.files_deleted === 1 ? 'file' : 'files'}. Series, seasons and episodes were kept.`;
      selected = []; inspected = null; offset = 0;
      ondeleted(captured);
      await load();
      if (current(epoch, captured) && !error) notice = `Deleted ${result.data.files_deleted} series ${result.data.files_deleted === 1 ? 'file' : 'files'}. Series, seasons and episodes were kept.`;
    } else {
      notice = '';
      error = `Series file deletion ${result.data.status}${result.data.error_code ? ` (${result.data.error_code})` : ''}.`;
    }
  }
  function shownValue(files: MediaFileResource[], field: Field) {
    const value = mixedFileValue(files, field);
    if (value.kind === 'mixed') return 'Mixed values';
    const file = files[0];
    if (!file) return 'Unknown';
    if (field === 'languages') return languageLabel(file.languages);
    if (field === 'quality' && file.quality) {
      const revision = file.quality.revision;
      return `${qualityLabel(file)}; ${revision ? `version ${revision.version}, real ${revision.real}${revision.is_repack ? ', repack' : ''}` : 'revision unknown'}`;
    }
    if (field === 'indexer_flags' && file.indexer_flags !== null) {
      if (file.indexer_flags === 0) return 'Known no flags';
      const choices = catalogs?.indexer_flags ?? [], mask = choices.reduce((bits, choice) => bits | choice.value, 0);
      if (file.indexer_flags > mask || (file.indexer_flags & ~mask) !== 0) return `Unrecognized flag mask ${file.indexer_flags}`;
      return choices.filter(choice => (file.indexer_flags! & choice.value) !== 0).map(choice => choice.label).join(', ');
    }
    if (field === 'release_type' && 'release_type' in file && file.release_type !== null) return catalogs?.release_types.find(choice => choice.value === file.release_type)?.label ?? `Unrecognized release type ${file.release_type}`;
    return fileValueLabel(value.value);
  }
  function qualityLabel(file: MediaFileResource) {
    if (!file.quality) return 'Unknown';
    return catalogs?.qualities.find(choice => choice.value === file.quality!.quality_id)?.label ?? `Unrecognized quality ${file.quality.quality_id}`;
  }
  const languageLabel = (ids: number[] | null) => ids === null ? 'Unknown' : ids.length === 0 ? 'Known empty' : ids.map(id => catalogs?.languages.find(choice => choice.value === id)?.label ?? `Unrecognized language ${id}`).join(', ');
  onDestroy(() => { alive = false; ++epoch; ++seriesDeletePollGen; clearTimeout(seriesDeleteTimer); });
</script>

<svelte:window onbeforeunload={event => { if (dirty || busy || uncertain || deleting) { event.preventDefault(); event.returnValue = ''; } }} />

<section aria-label={tr("File metadata")} aria-busy={loading || busy}>
  {#if pollError}<p role="status">{tr("File information may be out of date.")} {pollError}</p>{/if}
  {#if stale}<p role="status">{tr("An import completed. Your retained edit is unchanged; the file listing will refresh when the edit and any pending write are resolved.")}</p>{/if}
  <h2>{tr("Files and metadata")}</h2>
  {#if owner}
    <p>{owner.title} · {owner.domain === 'tv' ? tr('TV series') : tr('Movie')} {owner.id}</p>
    <p>{tr("Inspect stored file facts and correct metadata. Metadata edits do not move or rename files; Delete removes a file only after an explicit confirmation.")}</p>
    {#if loading}<p role="status">{tr("Loading file metadata and choices…")}</p>{/if}
    {#if busy}<p role="status">{tr("Saving or reading back file metadata…")}</p>{/if}
    {#if error}<p role="alert">{tr(error)}</p>{/if}
    {#if contextError}<p role="alert">{contextError}</p>{/if}
    {#if notice}<p role="status">{tr(notice)}</p>{/if}
    {#if relatedWrite !== 'idle'}<p role="status">{tr("Finish or reconcile the related library write before editing files.")}</p>{/if}
    {#if uncertain}<p role="alert">{tr("The write outcome has not been fully reconciled. Read back every attempted file before another edit. Missing files keep this recovery state open.")}</p>{/if}
    <button type="button" disabled={loading || busy || relatedWrite !== 'idle' || !active} onclick={refresh}>{uncertain ? tr('Read back attempted files') : tr('Reload file metadata')}</button>
    {#if page}
      <p>{page.total} {tr("files. Selection applies only to this page.")}</p>
      <div class="scroll"><table><thead><tr><th scope="col">{tr("Select")}</th><th scope="col">{tr("File")}</th><th scope="col">{tr("Stored quality / languages")}</th><th scope="col">{tr("Actions")}</th></tr></thead><tbody>
        {#each page.items as file (file.id)}<tr>
          <td><input type="checkbox" aria-label={tr('Select file {0}', { 0: file.id })} value={file.id} bind:group={selected} disabled={locked || editing.length > 0} /></td>
          <td>{tr("File")} {file.id}<span class="path">{file.relative_path ?? file.path}</span><span>{file.size === null ? tr('Size unknown') : `${file.size} stored bytes`}</span>
            {#if file.scene_name}<span class="path">{tr("Scene:")} {file.scene_name}</span>{/if}
            {#if !locked}
              {#key file}<ExtraFilesPanel domain={owner.domain} ownerId={owner.id} fileId={file.id} />{/key}
            {/if}
          </td>
          <td>{qualityLabel(file)}<br />{languageLabel(file.languages)}
            {#if file.custom_format_score !== null}<br />{tr("CF score:")} {file.custom_format_score > 0 ? `+${file.custom_format_score}` : file.custom_format_score}{/if}
            {#if file.quality_cutoff_not_met !== null}<br />{file.quality_cutoff_not_met ? tr('Below quality cutoff') : tr('Quality cutoff met')}{/if}
          </td>
          <td><button type="button" disabled={locked} onclick={() => inspect(file.id)}>{tr("Inspect file")} {file.id}</button><button type="button" disabled={locked || !catalogs} onclick={() => begin([file])}>{tr("Edit file")} {file.id}</button><button type="button" class="danger" disabled={locked || editing.length > 0} onclick={event => askDelete(event.currentTarget, [file])}>{tr("Delete file")} {file.id}</button></td>
        </tr>{:else}<tr><td colspan="4">{tr("No file records for this library item.")}</td></tr>{/each}
      </tbody></table></div>
      <div class="actions"><button type="button" disabled={locked || !catalogs || !selected.length} onclick={() => begin(page!.items.filter(file => selected.includes(file.id)))}>{tr("Edit selected files (")}{selected.length})</button>
        <button type="button" class="danger" disabled={locked || editing.length > 0 || !selected.length || selected.length > MAX_DELETE_FILES} onclick={event => askDelete(event.currentTarget, page!.items.filter(file => selected.includes(file.id)))}>{tr("Delete selected files (")}{selected.length})</button>
        {#if owner.domain === 'tv' && page.total > 0}
          <button type="button" class="danger" disabled={locked || editing.length > 0} onclick={event => askDeleteAllSeriesFiles(event.currentTarget)}>{tr("Delete all series files")}</button>
        {/if}
        <button type="button" disabled={locked || offset === 0} onclick={() => changePage(Math.max(0, offset - 25))}>{tr("Previous files")}</button>
        <button type="button" disabled={locked || offset + 25 >= page.total} onclick={() => changePage(offset + 25)}>{tr("Next files")}</button></div>
    {/if}
    {#if seriesDeleteCommand}
      <p role="status">Series file deletion ({seriesDeleteCommand.id}): {seriesDeleteCommand.status}{seriesDeleteCommand.status === 'succeeded' ? ` · ${seriesDeleteCommand.files_deleted} deleted` : ''}{seriesDeleteCommand.error_code ? ` · ${seriesDeleteCommand.error_code}` : ''}.
        {#if ['queued', 'running', 'retry_wait'].includes(seriesDeleteCommand.status)}
          <button type="button" onclick={() => owner && pollSeriesDelete(seriesDeleteCommand!.id, { ...owner }, epoch)}>{tr("Check series deletion status")}</button>
        {/if}
      </p>
    {/if}
    {#if confirmingSeriesDelete}
      <div class="confirm" role="alertdialog" aria-modal="false" aria-labelledby="series-delete-title" aria-describedby="series-delete-detail" tabindex="-1"
        {@attach confirmation(cancelSeriesDelete, confirmingSeriesDelete.opener)}>
        <h3 id="series-delete-title">{tr("Delete all files for")} {confirmingSeriesDelete.owner.title}?</h3>
        <p id="series-delete-detail">{tr("Queue deletion of all")} {confirmingSeriesDelete.total} {tr("episode")} {confirmingSeriesDelete.total === 1 ? 'file' : 'files'} {tr("for this series (")}{confirmingSeriesDelete.mode === 'recycle' ? 'moved to the TV recycle bin' : 'permanently deleted from disk'}{tr("). The series, seasons, and episode records will be kept.")}</p>
        <div class="actions"><button type="button" class="danger" disabled={seriesDeleteBusy} onclick={confirmDeleteAllSeriesFiles}>{tr("Confirm delete all series files")}</button><button type="button" disabled={seriesDeleteBusy} onclick={cancelSeriesDelete}>{tr("Cancel deletion")}</button></div>
      </div>
    {/if}
    {#if preparing}<p role="status">{tr("Reading recycle bin settings before confirming deletion…")}</p>{/if}
    {#if deleting}<p role="status">{tr("Deleting files… Cross-device recycling copies and verifies each file and can take a while.")}</p>{/if}
    {#if confirming}
      <div class="confirm" role="alertdialog" aria-modal="false" aria-labelledby="file-delete-title" aria-describedby="file-delete-detail" tabindex="-1"
        {@attach confirmation(cancelDelete, confirming.opener)}>
        <h3 id="file-delete-title">{confirming.plan.title}</h3>
        <p id="file-delete-detail">{confirming.plan.detail}</p>
        <ul aria-label={tr("Files to delete")}>{#each confirming.paths as path, index (confirming.ids[index])}<li>{tr("File")} {confirming.ids[index]}: <span class="path">{path}</span></li>{/each}</ul>
        <div class="actions"><button type="button" class="danger" disabled={deleting} onclick={confirmDelete}>{confirming.plan.confirm}</button><button type="button" disabled={deleting} onclick={cancelDelete}>{tr("Cancel deletion")}</button></div>
      </div>
    {/if}
    {#if inspected}
      <section aria-label={tr('File {0} facts', { 0: inspected.id })}><h3>{tr("File")} {inspected.id} {tr("facts")}</h3>
        <dl><dt>{tr("Path")}</dt><dd>{inspected.path}</dd><dt>{tr("Relative path")}</dt><dd>{inspected.relative_path ?? tr('Unavailable')}</dd><dt>{tr("Added")}</dt><dd>{inspected.date_added ?? tr('Unknown')}</dd>
          {#if 'season_number' in inspected}<dt>{tr("Season")}</dt><dd>{inspected.season_number ?? tr('Unknown')}</dd>{/if}
          {#if 'original_file_path' in inspected}<dt>{tr("Original path")}</dt><dd>{inspected.original_file_path ?? tr('Unknown')}</dd>{/if}
          {#each fields as field}<dt>{field.label}</dt><dd>{shownValue([inspected], field.key)}</dd>{/each}
          <dt>{tr("Custom-format score")}</dt><dd>{inspected.custom_format_score ?? tr('Unknown')}</dd>
          <dt>{tr("Matching format IDs")}</dt><dd>{inspected.custom_formats === null ? tr('Unknown') : inspected.custom_formats.join(', ') || tr('None')}</dd>
          <dt>{tr("Quality cutoff")}</dt><dd>{inspected.quality_cutoff_not_met === null ? tr('Unknown') : inspected.quality_cutoff_not_met ? tr('Below cutoff') : 'Met'}</dd>
        </dl>
        {#if inspected.media_info}<details><summary>{tr("Stored media information")}</summary><dl>{#each Object.entries(inspected.media_info) as [name, value]}<dt>{name.replaceAll('_', ' ')}</dt><dd>{fileValueLabel(value)}</dd>{/each}</dl></details>{:else}<p>{tr("Media information is unknown.")}</p>{/if}
        <button type="button" onclick={() => inspected = null}>{tr("Close file facts")}</button>
      </section>
    {/if}
    {#if editing.length && catalogs}
      <form onsubmit={event => { event.preventDefault(); void save(); }} aria-label={tr("Edit file metadata")}>
        <h3>{tr("Edit")} {editing.length === 1 ? `file ${editing[0].id}` : `${editing.length} selected files`}</h3>
        <p>Keep unchanged preserves each file's value. Clear records an unknown value. Set replaces the field for every selected file.</p>
        <p>{tr("Only explicitly changed fields are sent. Concurrent edits by another client are not detected by this API.")}</p>
        <fieldset disabled={locked || reconciled}><legend>{tr("Metadata changes")}</legend>
          {#each fields as field}
            <div class="field"><label>{field.label} {tr("action")}<select aria-label={tr('{0} action', { 0: field.label })} bind:value={actions[field.key]}><option value="keep">{tr("Keep unchanged")}</option><option value="clear">{tr("Clear to unknown")}</option><option value="set">{tr("Set value")}</option></select></label>
              <p>{tr("Before edit:")} {shownValue(editing, field.key)}</p>
              {#if actions[field.key] === 'set'}
                {#if field.key === 'quality'}
                  <label>{tr("Quality")}<select bind:value={qualityId}><option value="">{tr("Choose a quality")}</option>{#if qualityId && !catalogs.qualities.some(choice => String(choice.value) === qualityId)}<option value={qualityId}>{tr("Unrecognized quality")} {qualityId}</option>{/if}{#each catalogs.qualities as choice}<option value={String(choice.value)}>{choice.label}</option>{/each}</select></label>
                  <label>{tr("Quality revision")}<select bind:value={revisionMode}><option value="unknown">{tr("Replace revision with unknown")}</option><option value="known">{tr("Set complete revision")}</option></select></label>
                  {#if revisionMode === 'known'}<label>Revision version<input inputmode="numeric" bind:value={revisionVersion} /></label><label>{tr("Revision real")}<input inputmode="numeric" bind:value={revisionReal} /></label><label class="check"><input type="checkbox" bind:checked={repack} />{tr("Repack")}</label>{/if}
                {:else if field.key === 'languages'}
                  <fieldset><legend>Concrete languages</legend><div class="choices">{#each catalogs.languages as choice}<label class="check"><input type="checkbox" value={choice.value} bind:group={languageIds} />{choice.label}</label>{/each}</div>{#if languageIds.some(id => !catalogs!.languages.some(choice => choice.value === id))}<p role="alert">{tr("The retained language selection contains unsupported values. Clear the selection and choose concrete languages before saving this field.")}</p>{/if}<button type="button" onclick={() => languageIds = []}>{tr("Clear language selection")}</button><p>{tr("No selected languages sets a known empty list. Unknown language is a concrete entry, distinct from clearing the field.")}</p></fieldset>
                {:else if field.key === 'release_group'}<label>{tr("Release group")}<input bind:value={group} /></label><p>{tr("An empty value is saved as an empty string.")}</p>
                {:else if field.key === 'scene_name'}<label>{tr("Scene name")}<input maxlength="4096" bind:value={sceneName} /></label><p>Enter 1–4096 UTF-8 bytes without NUL, or choose Clear to unknown to erase the scene name.</p>
                {:else if field.key === 'edition'}<label>{tr("Edition")}<input bind:value={edition} /></label><p>{tr("An empty value is saved as an empty string.")}</p>
                {:else if field.key === 'indexer_flags'}<fieldset><legend>{tr("Indexer flags")}</legend><div class="choices">{#each catalogs.indexer_flags as choice}<label class="check"><input type="checkbox" value={choice.value} bind:group={flags} />{choice.label}</label>{/each}</div><p>{tr("No selected flags records known no flags.")}</p></fieldset>
                {:else if field.key === 'release_type'}<label>{tr("Release type")}<select bind:value={releaseType}><option value="">{tr("Choose a release type")}</option>{#each catalogs.release_types as choice}<option value={String(choice.value)}>{choice.label}</option>{/each}</select></label>{/if}
              {/if}
            </div>
          {/each}
          <button aria-keyshortcuts="Control+s Meta+s" type="submit" disabled={!dirty}>{tr("Save file metadata")}</button>
        </fieldset>
        {#if reconciled}
          <section aria-label={tr("Current file metadata readback")}><h4>{tr("Current values after readback")}</h4>
            {#each page?.items.filter(file => attempted?.ids.includes(file.id)) ?? [] as file (file.id)}<h5>{tr("File")} {file.id}</h5><dl>{#each fields as field}<dt>{field.label}</dt><dd>{shownValue([file], field.key)}</dd>{/each}</dl>{/each}
          </section><button type="button" disabled={locked} onclick={finishReview}>{tr("Finish readback review")}</button>
        {:else}<button type="button" disabled={locked} onclick={closeEdit}>{tr("Close metadata edit")}</button>{/if}
      </form>
    {/if}
  {:else}<p>{tr("Select a library item to inspect its files.")}</p>{/if}
</section>

<style>
  section{margin-block:1.5rem}h2,h3{overflow-wrap:anywhere}.scroll{overflow-x:auto}table{border-collapse:collapse;width:100%}th,td{text-align:left;vertical-align:top;padding:.65rem;border-bottom:1px solid #cbd5de}td .path{display:block;overflow-wrap:anywhere;max-width:28rem}td button{display:block;margin-bottom:.4rem}.actions{display:flex;gap:.6rem;flex-wrap:wrap;margin-block:.8rem}fieldset{min-width:0;border:1px solid #cbd5de;padding:1rem;margin-block:1rem}.field{padding-block:.75rem;border-bottom:1px solid #cbd5de}label{display:grid;gap:.35rem;margin-block:.5rem}.check{display:flex;align-items:center;gap:.5rem}.choices{display:grid;grid-template-columns:repeat(auto-fit,minmax(11rem,1fr));gap:.2rem .8rem}input:not([type=checkbox]),select{width:100%;max-width:32rem;min-width:0;box-sizing:border-box}dl{display:grid;grid-template-columns:minmax(8rem,1fr) 3fr;gap:.5rem}dd{margin:0;overflow-wrap:anywhere;white-space:pre-wrap}p{overflow-wrap:anywhere}[role=alert]{border-left:3px solid #a12637;padding-left:.75rem;color:var(--danger, #a12637)}.confirm{border:2px solid #a12637;padding:1rem;background:#fff7f8}.confirm .path{overflow-wrap:anywhere}.danger{color:var(--danger, #a12637)}button,select{min-height:2.5rem}@media(max-width:600px){dl{grid-template-columns:1fr}dd{margin-bottom:.5rem}fieldset{padding:.65rem}.choices{grid-template-columns:1fr}}
</style>
