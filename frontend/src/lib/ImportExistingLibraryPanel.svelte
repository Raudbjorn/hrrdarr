<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import PathPicker from './PathPicker.svelte';
  import SnapshotPreview from './SnapshotPreview.svelte';
  import { onMount, tick } from 'svelte';
  import { hashFor, importRootHash, libraryHash, type Route } from './routes';
  import { confirmNewRoot, freeSpace } from './root-usage';
  import { checkRootPage, matchesRoot, validRoot } from './root-readback';
  import type { MediaDomain, RootFolder, UnmappedFolder, LookupResult, RescanCommand, RescanStatus } from './api.generated';
  import ImportReview from './ImportReview.svelte';
  import UnmatchedFiles from './UnmatchedFiles.svelte';
  import { choicePatch, defaultChoices, type ImportChoices } from './import-choices';
  import { rescanText } from './rescan-state';
  import { certainMatch, folderIdentity } from './folder-match';
  import { listRootFolders, getRootFolder, createRootFolder, lookupLibrary, addLibrary, findLibraryByExternalId, createRescanCommand, getRescanCommand, ROOT_FOLDER_PAGE_SIZE } from './api';

  const tr = useTranslation();

  type ImportRoot = Extract<Route, { kind: 'import-root' }>;
  let { initial, onroute, preferredProfiles = {} }: { initial: ImportRoot | null; onroute: (hash: string) => Promise<boolean>; preferredProfiles?: Partial<Record<MediaDomain, number>> } = $props();

  type Phase = 'idle' | 'creating' | 'create_failed' | 'create_uncertain' | 'created' | 'rescanning' | 'rescan_failed' | 'succeeded';
  type Row = {
    key: string;
    folder: UnmappedFolder;
    included: boolean;
    term: string;
    searching: boolean;
    request?: AbortController;
    searched: boolean;
    searchError: string;
    results: LookupResult[];
    choice: LookupResult | null;
    /** The match came from the folder name, so discarding it loses no work. */
    matchedByName: boolean;
    /** A person has searched, chosen, rejected or skipped here, so automatic matching stays away. */
    manual: boolean;
    skipped: boolean;
    /** The library settings the title is created with. */
    settings: ImportChoices;
    phase: Phase;
    libraryItemId: number | null;
    createError: string;
    rescanId: string | null;
    rescanStatus: RescanStatus | null;
    rescanDetail: RescanCommand | null;
    rescanError: string;
  };

  let domain: MediaDomain = $state('tv');
  let step: 'opening' | 'roots' | 'folders' | 'summary' | 'progress' = $state('roots');

  // Roots are read one bounded page at a time (each root carries a filesystem observation).
  let roots: RootFolder[] = $state([]);
  let rootsOffset = $state(0), rootsTotal = $state(0), rootsRequested = $state(0), rootsLoaded = $state(false);
  let rootsLoading = $state(false), rootsError = $state('');
  let rootList = $state<HTMLUListElement>(), rootPager = $state<HTMLElement>(), rootRetry = $state<HTMLButtonElement>();
  let newRootPath = $state(''), addingRoot = $state(false), addRootError = $state('');
  let rootUncertain = $state(false), rootNotice = $state('');
  const rootLocked = $derived(addingRoot || rootUncertain);
  // The root created last stays selectable even if ordering puts it on another page.
  let addedRoot: RootFolder | null = $state(null);
  let rootId: number | null = $state(null);
  let selectedRoot: RootFolder | null = $state(null);

  let rows: Row[] = $state([]);
  let foldersLoading = $state(false), foldersError = $state('');
  let batchRunning = $state(false);

  let alive = true, rootsVersion = 0, foldersVersion = 0;
  const lastPageOffset = (total: number) => Math.max(0, Math.floor((total - 1) / ROOT_FOLDER_PAGE_SIZE) * ROOT_FOLDER_PAGE_SIZE);
  let pollTimer: ReturnType<typeof setTimeout> | undefined;

  function freshRow(folder: UnmappedFolder): Row {
    return {
      key: folder.path, folder, included: false, term: folderIdentity(folder.name, domain).term, matchedByName: false, manual: false, searching: false, searched: false, searchError: '', results: [], choice: null, skipped: false, settings: defaultChoices(),
      phase: 'idle', libraryItemId: null, createError: '', rescanId: null, rescanStatus: null, rescanDetail: null, rescanError: '',
    };
  }
  function updateRow(key: string, patch: Partial<Row>) {
    rows = rows.map(row => row.key === key ? { ...row, ...patch } : row);
  }

  function observationText(root: RootFolder): string {
    switch (root.observation) {
      case 'available': return root.unmapped_folders === null ? 'Observed, but folder contents are unknown.' : root.unmapped_folders.length === 1 ? '1 unmapped folder.' : `${root.unmapped_folders.length} unmapped folders.`;
      case 'busy': return 'Too many concurrent folder scans; try again shortly.';
      case 'timeout': return 'The folder scan timed out; try again.';
      case 'limited': return 'This folder has too many entries to list safely.';
      case 'inaccessible': return 'This path is not accessible right now.';
      default: return 'Unknown observation state.';
    }
  }

  // The newest request owns the list: a superseded page or an old-domain page is dropped.
  async function loadRoots(offset: number, trigger?: HTMLButtonElement) {
    if (rootLocked) return;
    const version = ++rootsVersion, scope = domain;
    const invalidPage = 'Root folders could not be read: invalid API response.';
    rootsLoading = true; rootsError = '';
    // A deletion can invalidate the requested page. Allow one jump back, in the same request generation.
    for (let attempt = 0; attempt < 2; attempt++) {
      rootsRequested = offset;
      const result = await listRootFolders(scope, offset);
      if (!alive || version !== rootsVersion || scope !== domain) return;
      if (!result.ok) { rootsError = result.error; break; }
      const page = result.data;
      if (!Array.isArray(page?.items) || !Number.isSafeInteger(page.total) || page.total < 0 || page.offset !== offset) {
        rootsError = invalidPage; break;
      }
      if (page.items.length === 0 && page.total > 0) {
        if (attempt > 0 || offset < page.total) { rootsError = invalidPage; break; }
        offset = lastPageOffset(page.total);
        continue;
      }
      roots = page.items; rootsTotal = page.total; rootsOffset = page.total === 0 ? 0 : offset;
      rootsLoaded = true;
      break;
    }
    rootsLoading = false;

    if (!trigger) return;
    await tick();
    if (!alive || version !== rootsVersion || step !== 'roots') return;
    // Don't steal focus if the user moved on while the request was pending.
    if (document.activeElement !== trigger && document.activeElement !== document.body) return;
    if (trigger.isConnected && !trigger.disabled) trigger.focus();
    else (rootRetry ?? rootPager?.querySelector<HTMLButtonElement>('button:enabled') ?? rootList)?.focus();
  }
  const switchingLocked = $derived(batchRunning || rootLocked || rows.some(row => row.phase === 'rescanning'));
  async function changeDomain(next: MediaDomain) {
    if (switchingLocked || domain === next) return;
    if (rootId !== null && !await onroute(hashFor('import-existing'))) return;
    resetDomain(next);
    void loadRoots(0);
  }
  function resetDomain(next: MediaDomain) {
    domain = next; rootNotice = ''; rootsError = ''; addRootError = ''; newRootPath = '';
    roots = []; rootsOffset = 0; rootsTotal = 0; rootsLoaded = false; addedRoot = null;
  }
  export async function openRoot(next: ImportRoot | null): Promise<boolean> {
    if (next ? domain === next.domain && rootId === next.id : rootId === null) return true;
    if (switchingLocked) return false;
    if (rows.some(row => row.phase === 'create_uncertain' || (row.phase === 'idle' && row.choice && !row.matchedByName)) &&
        !await confirmAction('Leave this root and discard the current matches and recovery details?')) return false;
    ++rootsVersion; ++foldersVersion; stopMatching();
    rootsLoading = false; foldersLoading = false; foldersError = '';
    selectedRoot = null; rows = [];
    rootId = next?.id ?? null;
    if (next) {
      if (domain !== next.domain) resetDomain(next.domain);
      step = 'opening';
      void readLinkedRoot(next.id);
    } else {
      step = 'roots';
      // Switching the domain in this same turn supersedes the old page.
      const version = rootsVersion;
      void tick().then(() => { if (alive && version === rootsVersion) void loadRoots(rootsOffset); });
    }
    return true;
  }
  async function readLinkedRoot(id: number) {
    const version = ++foldersVersion, scope = domain;
    foldersError = ''; foldersLoading = true;
    const result = await getRootFolder(scope, id);
    if (!alive || version !== foldersVersion) return;
    foldersLoading = false;
    if (!result.ok) { foldersError = result.error; return; }
    const root = result.data;
    if (!validRoot(root, scope) || root.id !== id || (root.unmapped_folders !== null && !Array.isArray(root.unmapped_folders))) {
      foldersError = 'The server did not return the requested root folder.';
    } else if (root.unmapped_folders === null) {
      foldersError = observationText(root);
    } else {
      chooseRoot(root);
    }
  }
  async function checkNewRoot() {
    if (!rootUncertain || rootsLoading) return;
    rootsLoading = true;
    addRootError = '';
    const result = await listRootFolders(domain, 0, newRootPath.trim());
    if (!alive) return;
    rootsLoading = false;
    if (!result.ok) { addRootError = result.error; return; }
    const page = result.data;
    const check = checkRootPage(page, domain, newRootPath, ROOT_FOLDER_PAGE_SIZE);
    if (check === 'incomplete' || page.items.some(root => root.unmapped_folders !== null && !Array.isArray(root.unmapped_folders))) {
      rootNotice = '';
      addRootError = 'Incomplete root lookup. Check again before saving.';
      return;
    }
    rootUncertain = false;
    if (check === 'absent') {
      rootNotice = 'No matching saved root. Review the path before saving again.';
      return;
    }
    // Keep the exact match selectable if the normal list has changed or is busy.
    addedRoot = check;
    rootNotice = `Matching root folder found at ${check.path}.`;
    newRootPath = '';
    await loadRoots(lastPageOffset(rootsTotal + 1));
  }
  async function submitNewRoot() {
    if (rootLocked || batchRunning || !newRootPath.trim()) return;
    const scope = domain, previousTotal = rootsTotal;
    addingRoot = true; addRootError = ''; rootNotice = '';
    const wanted = await confirmNewRoot(scope, newRootPath);
    if (!alive) return;
    if (!wanted) { addingRoot = false; return; }
    const result = await createRootFolder(scope, newRootPath.trim());
    if (!alive) return;
    addingRoot = false;
    if (scope !== domain) return;
    if (!result.ok || !matchesRoot(result.data, scope, newRootPath)) {
      rootUncertain = result.ok || result.status === undefined || result.status === 408 || result.status >= 500;
      if (rootUncertain) {
        // Discard reads started before the save. Only checkNewRoot may settle it.
        ++rootsVersion; rootsLoading = false; addedRoot = null;
      } else if (!result.ok) addRootError = result.error;
      return;
    }
    newRootPath = ''; addedRoot = result.data;
    rootNotice = `Added root folder ${result.data.path}.`;
    // Roots are listed by ascending id, so the new root normally lands on the last page.
    await loadRoots(lastPageOffset(previousTotal + 1));
  }
  function chooseRoot(root: RootFolder) {
    if (batchRunning || rootLocked || root.unmapped_folders === null) return;
    if (!validRoot(root, domain)) { rootsError = 'Invalid root folder.'; return; }
    // A click already has the observed folder. History and reloads need a fresh scoped read.
    if (rootId === null) {
      rootId = root.id;
      onroute(importRootHash(domain, root.id));
    }
    selectedRoot = root;
    rows = root.unmapped_folders.map(freshRow);
    step = 'folders';
    void matchByName();
  }

  async function refreshFolders() {
    if (!selectedRoot || foldersLoading) return;
    const version = ++foldersVersion, scope = domain, id = selectedRoot.id;
    foldersLoading = true; foldersError = '';
    const result = await getRootFolder(scope, id);
    if (!alive || version !== foldersVersion) return;
    foldersLoading = false;
    if (!result.ok) { foldersError = result.error; return; }
    selectedRoot = result.data;
    if (result.data.unmapped_folders) {
      const freshList = result.data.unmapped_folders;
      const freshPaths = new Set(freshList.map(f => f.path));
      const existingByPath = new Map(rows.map(row => [row.folder.path, row]));
      const current = freshList.map(folder => existingByPath.get(folder.path) ?? freshRow(folder));
      const keepInProgress = rows.filter(row => !freshPaths.has(row.folder.path) && row.phase !== 'idle');
      rows = [...current, ...keepInProgress];
      if (step === 'folders') void matchByName();
    } else {
      foldersError = `Folder contents could not be refreshed: ${observationText(result.data)}`;
    }
  }

  // Looks up every folder nobody has touched yet, a few at a time. Only an ID tag or one exact
  // title and year selects a match; other results are listed for a person to choose from.
  const MATCH_CONCURRENCY = 3, MATCH_FAILURE_LIMIT = 3;
  let activeMatch: AbortController | undefined;
  let matching = $state(false), matchTotal = $state(0), matchDone = $state(0), matchNotice = $state('');
  const untouched = (row: Row) => row.phase === 'idle' && !row.manual && !row.choice && !row.searching && (!row.searched || row.searchError !== '');
  const unmatched = $derived(rows.filter(untouched).length);
  function stopMatching() {
    activeMatch?.abort();
    matching = false;
    rows = rows.map(row => row.searching && !row.manual ? {...row, searching: false} : row);
  }
  async function matchByName() {
    stopMatching();
    activeMatch = new AbortController();
    const { signal } = activeMatch, scope = domain;
    const current = () => alive && !signal.aborted && scope === domain;
    const queue = rows.filter(untouched).map(row => row.key);
    matchNotice = ''; matchDone = 0; matchTotal = queue.length;
    if (!queue.length) { matching = false; return; }
    matching = true;
    let failures = 0;
    const worker = async () => {
      while (current() && failures < MATCH_FAILURE_LIMIT) {
        const key = queue.shift();
        if (key === undefined) return;
        const row = rows.find(candidate => candidate.key === key);
        if (row && untouched(row)) {
          const answered = await matchRow(row, scope, signal);
          if (failures < MATCH_FAILURE_LIMIT) failures = answered ? 0 : failures + 1;
        }
        if (current()) matchDone++;
      }
    };
    await Promise.all(Array.from({ length: MATCH_CONCURRENCY }, worker));
    if (!current()) return;
    matching = false;
    if (failures >= MATCH_FAILURE_LIMIT && queue.length) matchNotice = 'Automatic matching stopped because the catalogue is not answering.';
  }
  // Returns whether the catalogue answered.
  async function matchRow(row: Row, scope: MediaDomain, signal: AbortSignal): Promise<boolean> {
    const folder = folderIdentity(row.folder.name, scope);
    updateRow(row.key, { searching: true, searchError: '', results: [] });
    const settle = (patch: Partial<Row>) => {
      if (!alive || signal.aborted || scope !== domain) return;
      const latest = rows.find(candidate => candidate.key === row.key);
      if (!latest || latest.manual || step !== 'folders') return;
      updateRow(row.key, { searching: false, searched: true, ...patch });
    };
    const result = await lookupLibrary(scope, folder.ids[0] ?? folder.term, signal);
    if (!result.ok) { settle({ searchError: result.error }); return false; }
    const results = result.data.filter(item => item.media_type === scope);
    const choice = certainMatch(folder, results);
    settle(choice ? { results, choice, included: true, matchedByName: true } : { results });
    return true;
  }
  async function searchFolder(row: Row) {
    if (row.searching) return;
    const term = row.term.trim() || row.folder.name;
    const request = new AbortController();
    updateRow(row.key, { request, searching: true, searchError: '', searched: false, results: [], manual: true });
    const scope = domain;
    const result = await lookupLibrary(scope, term, request.signal);
    if (!alive || scope !== domain || request.signal.aborted || !rows.some(item => item.request === request)) return;
    if (result.ok) updateRow(row.key, { request: undefined, searching: false, searched: true, results: result.data.filter(item => item.media_type === scope) });
    else updateRow(row.key, { request: undefined, searching: false, searched: true, searchError: result.error });
  }
  function pickResult(row: Row, choice: LookupResult) {
    updateRow(row.key, { choice, skipped: false, included: true, matchedByName: false, manual: true });
  }
  function changeMatch(row: Row) {
    updateRow(row.key, { choice: null, included: false, matchedByName: false, manual: true, searched: row.results.length > 0, searchError: '' });
  }
  function editTerm(row: Row) {
    row.request?.abort();
    row.manual = true;
    row.searching = row.searched = false;
    row.results = [];
    row.searchError = '';
  }
  function toggleSkip(row: Row) {
    row.request?.abort();
    updateRow(row.key, row.skipped ? { skipped: false } : { skipped: true, searching: false, manual: true, included: false, choice: null, matchedByName: false, results: [], searched: false });
  }
  function toggleIncluded(row: Row) {
    if (!row.choice) return;
    updateRow(row.key, { included: !row.included });
  }

  function changeSettings(keys: readonly string[], change: Partial<ImportChoices>) {
    const targets = new Set(keys);
    rows = rows.map(row => targets.has(row.key) ? { ...row, settings: { ...row.settings, ...change } } : row);
  }

  const importable = $derived(rows.filter(row => row.included && row.choice));
  // What Start import acts on; a title that exists already keeps the settings it was created with.
  const pending = $derived(importable.filter(row => row.phase === 'idle' || row.phase === 'create_failed'));
  // Only rows after the first with a given match are flagged: the first will actually be
  // created; later ones sharing its catalogue id will be rejected as duplicates.
  const duplicateRowKeys = $derived.by(() => {
    const seen = new Set<string>(), duplicateOf = new Set<string>();
    for (const row of importable) {
      const key = `${row.choice!.media_type}:${row.choice!.external_id}`;
      if (seen.has(key)) duplicateOf.add(row.key); else seen.add(key);
    }
    return duplicateOf;
  });

  function schedulePoll() {
    clearTimeout(pollTimer);
    if (alive && !document.hidden && rows.some(row => row.phase === 'rescanning')) pollTimer = setTimeout(() => void pollRescans(), 5000);
  }
  function settleRescan(status: RescanStatus): Phase {
    if (status === 'succeeded' || status === 'skipped') return 'succeeded';
    if (status === 'failed' || status === 'cancelled') return 'rescan_failed';
    return 'rescanning';
  }
  async function fireRescan(row: Row) {
    const scope = domain;
    const result = await createRescanCommand(scope, row.libraryItemId!, 'normal');
    if (!alive || scope !== domain) return;
    if (!result.ok) { updateRow(row.key, { phase: 'rescan_failed', rescanError: `${result.error}${result.code ? ` (${result.code})` : ''}` }); return; }
    const command = result.data.commands[0];
    if (!command) { updateRow(row.key, { phase: 'rescan_failed', rescanError: 'Rescan request returned no command for this target.' }); return; }
    updateRow(row.key, { rescanId: command.id, rescanDetail: command, rescanStatus: command.status, phase: settleRescan(command.status) });
    schedulePoll();
  }
  async function retryRescan(row: Row) {
    updateRow(row.key, { phase: 'created', rescanError: '' });
    await fireRescan(row);
  }
  async function pollRescans() {
    if (!alive || document.hidden) return;
    const scope = domain;
    const pending = rows.filter(row => row.phase === 'rescanning' && row.rescanId);
    if (!pending.length) return;
    const results = await Promise.all(pending.map(row => getRescanCommand(scope, row.rescanId!)));
    if (!alive || scope !== domain) return;
    pending.forEach((row, index) => {
      const result = results[index];
      if (result.ok) updateRow(row.key, { rescanDetail: result.data, rescanStatus: result.data.status, phase: settleRescan(result.data.status) });
      else if (result.status === 404) updateRow(row.key, { phase: 'rescan_failed', rescanError: result.error });
      else updateRow(row.key, { rescanError: result.error });
    });
    schedulePoll();
  }

  async function createAndRescan(key: string) {
    const scope = domain;
    const row = rows.find(r => r.key === key);
    if (!row || !row.choice) return;
    updateRow(key, { phase: 'creating', createError: '' });
    const result = await addLibrary(scope, row.choice.external_id, row.folder.path, choicePatch(scope, $state.snapshot(row.settings)));
    if (!alive || scope !== domain) return;
    if (result.ok) {
      updateRow(key, { phase: 'created', libraryItemId: result.data.id });
      const created = rows.find(r => r.key === key);
      if (created) await fireRescan(created);
    } else if (result.status === undefined) {
      updateRow(key, { phase: 'create_uncertain', createError: `${result.error} The outcome is unknown. Use "Check current state" below before retrying; this folder was not retried automatically.` });
    } else {
      updateRow(key, { phase: 'create_failed', createError: `${result.error}${result.code ? ` (${result.code})` : ''}` });
    }
  }
  async function runImport() {
    if (batchRunning) return;
    batchRunning = true; step = 'progress';
    const scope = domain;
    const targets = pending.map(row => row.key);
    for (const key of targets) {
      if (!alive || scope !== domain) break;
      await createAndRescan(key);
    }
    if (alive && scope === domain) batchRunning = false;
  }

  async function reconcileUncertain(row: Row) {
    if (!selectedRoot) return;
    const scope = domain, id = selectedRoot.id;
    const result = await getRootFolder(scope, id);
    if (!alive || scope !== domain) return;
    if (!result.ok) { updateRow(row.key, { createError: `${row.createError} Reload failed: ${result.error}` }); return; }
    selectedRoot = result.data;
    if (result.data.unmapped_folders === null) {
      updateRow(row.key, { createError: `Root folder observation is still uncertain (${observationText(result.data)}). Try checking again shortly.` });
      return;
    }
    const stillUnmapped = result.data.unmapped_folders.some(folder => folder.path === row.folder.path);
    if (stillUnmapped) { updateRow(row.key, { phase: 'idle', createError: '' }); return; }
    if (!row.choice) return;
    const found = await findLibraryByExternalId(scope, row.choice.external_id);
    if (!alive || scope !== domain) return;
    // The tvdb_id/tmdb_id filter alone does not prove this is *our* create: require the path to
    // match too, so a same-id entry someone else added is never mistaken for this uncertain write.
    const item = found.ok ? found.data.items.find(candidate => normalizePath(candidate.path) === normalizePath(row.folder.path)) : undefined;
    if (!item) {
      updateRow(row.key, { createError: 'This folder no longer appears as unmapped, but no library entry at this exact path could be found automatically. Check your library manually before retrying; do not retry blindly.' });
      return;
    }
    updateRow(row.key, { phase: 'created', libraryItemId: item.id, createError: '' });
    const created = rows.find(r => r.key === row.key);
    if (created) await fireRescan(created);
  }
  function normalizePath(value: string): string {
    return value.replace(/\/+$/, '');
  }
  async function runSingle(action: () => Promise<void>) {
    if (batchRunning) return;
    batchRunning = true;
    const scope = domain;
    await action();
    if (alive && scope === domain) batchRunning = false;
  }

  function phaseLabel(row: Row): string {
    switch (row.phase) {
      case 'idle': return 'Not started';
      case 'creating': return 'Creating library entry…';
      case 'create_failed': return 'Failed to create';
      case 'create_uncertain': return 'Outcome unknown';
      case 'created': return 'Created; starting file scan…';
      case 'rescanning': return `Scanning files (${row.rescanStatus ?? 'queued'})…`;
      case 'rescan_failed': return 'File scan did not complete';
      case 'succeeded': return 'Done';
      default: return row.phase;
    }
  }

  onMount(() => {
    alive = true;
    if (initial) openRoot(initial); else void loadRoots(0);
    const visible = () => { clearTimeout(pollTimer); if (!document.hidden) void pollRescans(); };
    document.addEventListener('visibilitychange', visible);
    return () => { alive = false; activeMatch?.abort(); ++rootsVersion; ++foldersVersion; clearTimeout(pollTimer); document.removeEventListener('visibilitychange', visible); };
  });
</script>

<svelte:window onbeforeunload={event=>{if(rootLocked){event.preventDefault();event.returnValue='';}}} />

<section aria-labelledby="import-existing-heading" class="import-existing">
  <div class="heading">
    <div>
      <h1 id="import-existing-heading">{tr("Import existing library")}</h1>
      <p>{tr("Point hrrdarr at a root folder that already contains series or movie folders on disk, match each one to a catalogue title, and add it. Adding creates the library entry only; a rescan then associates the folder's existing files.")}</p>
    </div>
    <nav aria-label={tr("Import domain")}><button aria-pressed={domain === 'tv'} disabled={switchingLocked} onclick={() => changeDomain('tv')}>{tr("TV")}</button><button aria-pressed={domain === 'movies'} disabled={switchingLocked} onclick={() => changeDomain('movies')}>{tr("Movies")}</button></nav>
    {#if addingRoot}<p role="status">{tr("Finish adding the root folder before switching between TV and movies.")}</p>{/if}
  </div>

  {#if step === 'roots'}
    {#key domain}
      <SnapshotPreview application={domain === 'tv' ? 'sonarr' : 'radarr'} />
    {/key}
  {/if}

  <ol class="steps" aria-label={tr("Import steps")}>
    <li aria-current={step === 'roots' ? 'step' : undefined}>{tr("1. Root folder")}</li>
    <li aria-current={step === 'folders' ? 'step' : undefined}>{tr("2. Match folders")}</li>
    <li aria-current={step === 'summary' ? 'step' : undefined}>3. Review</li>
    <li aria-current={step === 'progress' ? 'step' : undefined}>{tr("4. Import")}</li>
  </ol>

  {#if step === 'opening'}
    {#if foldersLoading}<p role="status">{tr("Loading root folder…")}</p>{/if}
    {#if foldersError}
      <p role="alert">{foldersError}</p>
      <button onclick={() => void readLinkedRoot(rootId!)}>{tr("Retry loading root folder")}</button>
    {/if}
    <button onclick={() => onroute(hashFor('import-existing'))}>{tr("Back to root folders")}</button>
  {/if}
  {#if step === 'roots'}
    <div class="step-body">
      {#if rootsLoading}<p role="status">{tr("Loading root folders…")}</p>{/if}
      {#if rootsError}<p role="alert" class="error">{rootsError}</p><button bind:this={rootRetry} disabled={rootLocked} onclick={(event) => void loadRoots(rootsRequested, event.currentTarget)}>{tr("Retry loading root folders")}</button>{/if}
      {#if rootsLoaded && !rootsError}
        {#if rootsTotal === 0}<p>{tr("No root folders registered for")} {domain === 'tv' ? tr('TV') : 'movies'} {tr("yet. Add one below.")}</p>{/if}
        <ul bind:this={rootList} tabindex="-1" class="collection" aria-label={tr("Root folders")}>
          {#each roots as root (root.id)}
            <li>
              <button aria-label={root.path} aria-describedby={`import-root-${root.id}`} aria-pressed={selectedRoot?.id === root.id} disabled={batchRunning || rootLocked || root.unmapped_folders === null} onclick={() => chooseRoot(root)}>
                <span>{root.path} <small id={`import-root-${root.id}`}>{observationText(root)} {freeSpace(root)}</small></span>
              </button>
            </li>
          {/each}
        </ul>
        {#if rootsTotal > ROOT_FOLDER_PAGE_SIZE || rootsOffset > 0}
          {@const currentPage = Math.floor(rootsOffset / ROOT_FOLDER_PAGE_SIZE) + 1}
          {@const totalPages = Math.max(1, Math.ceil(rootsTotal / ROOT_FOLDER_PAGE_SIZE))}
          <nav bind:this={rootPager} class="actions" aria-label={tr("Root folder pages")}>
            <button type="button" disabled={rootLocked || rootsOffset === 0} onclick={(event) => void loadRoots(Math.max(0, rootsOffset - ROOT_FOLDER_PAGE_SIZE), event.currentTarget)}>{tr("Previous root folders")}</button>
            <span aria-live="polite">{tr("Page")} {currentPage} of {totalPages} ({rootsTotal} {tr("root folder")}{rootsTotal === 1 ? '' : 's'})</span>
            <button type="button" disabled={rootLocked || rootsOffset + roots.length >= rootsTotal} onclick={(event) => void loadRoots(rootsOffset + ROOT_FOLDER_PAGE_SIZE, event.currentTarget)}>{tr("Next root folders")}</button>
          </nav>
        {/if}
      {/if}
      {#if rootNotice}<p role="status">{rootNotice}</p>{/if}
      {#if addedRoot && !roots.some(root => root.id === addedRoot!.id && root.unmapped_folders !== null)}
        <button disabled={batchRunning || rootLocked || addedRoot.unmapped_folders === null} onclick={() => chooseRoot(addedRoot!)}>{tr("Select")} {addedRoot.path}</button>
      {/if}
      {#if rootUncertain}
        <p role="alert">{tr("Root folder save unconfirmed. Check the saved roots before continuing.")}</p>
        <button type="button" disabled={rootsLoading} onclick={checkNewRoot}>{tr("Check saved roots")}</button>
      {/if}
      <form onsubmit={(event) => { event.preventDefault(); void submitNewRoot(); }}>
        <label>{tr("Add a root folder")}<input bind:value={newRootPath} disabled={rootLocked} oninput={()=>rootNotice=''} required maxlength="4096" placeholder={domain === 'tv' ? '/library/tv' : '/library/movies'} /></label>
        <PathPicker label={tr('Browse root folders')} path={newRootPath} disabled={rootLocked} choose={value=>{newRootPath=value;rootNotice='';}} />
        {#if addRootError}<p role="alert" class="error">{addRootError}</p>{/if}
        <button class="primary" disabled={rootLocked}>{addingRoot ? tr('Checking folder…') : tr('Add root folder')}</button>
      </form>
    </div>
  {/if}

  {#if step === 'folders' && selectedRoot}
    <div class="step-body">
      <div class="section-heading"><h2>{selectedRoot.path}</h2><button disabled={foldersLoading || matching} onclick={refreshFolders}>{foldersLoading ? tr('Refreshing…') : tr('Refresh folder list')}</button></div>
      {#if foldersError}<p role="alert" class="error">{foldersError}</p>{/if}
      {#if rows.length === 0}
        <p>{tr("No unmapped folders under this root. Every folder here already belongs to your library.")}</p>
      {:else}
        <div class="matching">
          {#if matching}
            <p role="status">{tr("Matching folders by name:")} {matchDone} of {matchTotal}</p>
            <button onclick={stopMatching}>{tr("Stop matching")}</button>
          {:else}
            <p role="status">{matchNotice} {importable.length} of {rows.length} {tr("folder(s) selected. Check each match before importing.")}</p>
            {#if unmatched > 0}<button onclick={() => void matchByName()}>{tr("Match")} {unmatched} {tr("remaining folder(s)")}</button>{/if}
          {/if}
        </div>
        <ul class="rows">
          {#each rows as row (row.key)}
            <li class="row">
              <div class="row-head">
                <label class="check"><input type="checkbox" checked={row.included} disabled={!row.choice} onchange={() => toggleIncluded(row)} />{row.folder.relative_path}</label>
                {#if row.skipped}<span class="skip-tag">{tr("Skipped")}</span>{/if}
              </div>
              {#if row.skipped}
                <button onclick={() => toggleSkip(row)}>{tr("Undo skip for")} {row.folder.name}</button>
              {:else if row.choice}
                <p>{tr("Matched:")} <strong>{row.choice.title}</strong> {row.choice.year ?? ''} <small>{domain === 'tv' ? 'TVDB' : 'TMDB'} {row.choice.external_id}</small>{#if row.matchedByName} <small>{tr("Matched by folder name")}</small>{/if}</p>
                <button onclick={() => changeMatch(row)}>{tr("Change match for")} {row.folder.name}</button>
              {:else}
                <form onsubmit={(event) => { event.preventDefault(); void searchFolder(row); }}>
                  <label>{tr("Search catalogue for")} {'"'}{row.folder.name}{'"'}<input bind:value={row.term} oninput={() => editTerm(row)} maxlength="256" /></label>
                  <button disabled={row.searching}>{row.searching ? 'Searching…' : `Search for ${row.folder.name}`}</button>
                </form>
                {#if row.searchError}<p role="alert" class="error">{row.searchError}</p>{/if}
                {#if row.searched && !row.searching && row.results.length === 0 && !row.searchError}<p>{tr("No matches. Try a different title or catalogue ID, or skip this folder.")}</p>{/if}
                {#if row.results.length > 0}
                  <ul class="lookup-results">
                    {#each row.results as result (`${result.media_type}:${result.external_id}`)}
                      <li><button onclick={() => pickResult(row, result)}>{result.title} {result.year ?? ''}<small>{domain === 'tv' ? 'TVDB' : 'TMDB'} {result.external_id}</small></button></li>
                    {/each}
                  </ul>
                {/if}
                <button onclick={() => toggleSkip(row)}>{tr("Skip")} {row.folder.name}{tr(", no match")}</button>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
      <div class="actions">
        <button disabled={switchingLocked} onclick={() => onroute(hashFor('import-existing'))}>{tr("Back to root folders")}</button>
        <button class="primary" disabled={matching || foldersLoading || pending.length === 0} onclick={() => step = 'summary'}>{tr("Review")} {pending.length} {tr("selected folder(s)")}</button>
      </div>
    </div>
  {/if}

  {#if step === 'summary'}
    <div class="step-body">
      <h2>{tr("Review before importing")}</h2>
      {#if pending.length === 0}
        <p>{tr("No folders are matched and included yet.")}</p>
      {:else}
        <p>{pending.length} {tr("folder(s) will be created in")} {domain === 'tv' ? tr('TV') : 'movie'} {tr("library and immediately rescanned for existing files.")}</p>
        {#key domain}<ImportReview {domain} rows={pending} duplicates={duplicateRowKeys} preferred={preferredProfiles[domain]} onchange={changeSettings} />{/key}
      {/if}
      <div class="actions">
        <button onclick={() => step = 'folders'}>{tr("Back to folder matching")}</button>
        <button class="primary" disabled={pending.length === 0 || pending.some(row => row.settings.profile === undefined)} onclick={runImport}>{tr("Start import")}</button>
      </div>
    </div>
  {/if}

  {#if step === 'progress'}
    <div class="step-body">
      <div class="section-heading"><h2>{tr("Import progress")}</h2><button disabled={foldersLoading || matching} onclick={refreshFolders}>{foldersLoading ? tr('Refreshing…') : tr('Refresh root folder observation')}</button></div>
      {#if foldersError}<p role="alert" class="error">{foldersError}</p>{/if}
      <ul class="rows">
        {#each importable as row (row.key)}
          <li class="row">
            <p><strong>{row.folder.path}</strong> → {row.choice!.title} {row.choice!.year ?? ''}</p>
            <p role="status">{phaseLabel(row)}</p>
            {#if row.phase === 'create_failed' || row.phase === 'create_uncertain'}<p role="alert" class="error">{row.createError}</p>{/if}
            {#if row.phase === 'idle' || row.phase === 'create_failed'}<button disabled={batchRunning} onclick={() => void runSingle(() => createAndRescan(row.key))}>{tr("Retry create for")} {row.folder.name}</button>{/if}
            {#if row.phase === 'create_uncertain'}<button disabled={batchRunning} onclick={() => void runSingle(() => reconcileUncertain(row))}>{tr("Check whether")} {row.folder.name} {tr("was created")}</button>{/if}
            {#if row.phase === 'rescan_failed'}
              <p role="alert" class="error">{row.rescanError || `Rescan ${row.rescanStatus ?? 'did not complete'}${row.rescanDetail?.skip_reason ? `: ${row.rescanDetail.skip_reason}` : ''}${row.rescanDetail?.error_code ? ` (${row.rescanDetail.error_code})` : ''}`}</p>
              <button disabled={batchRunning} onclick={() => void runSingle(() => retryRescan(row))}>{tr("Retry file scan for")} {row.folder.name}</button>
            {/if}
            {#if row.phase === 'succeeded'}
{#if row.rescanDetail}<p>{rescanText(row.rescanDetail)}</p><UnmatchedFiles command={row.rescanDetail} />{/if}
              <a href={libraryHash(domain, row.libraryItemId!)}>{tr("Open")} {row.choice!.title}</a>
            {/if}
          </li>
        {/each}
      </ul>
      <div class="actions"><button disabled={batchRunning} onclick={() => { step = 'folders'; }}>{tr("Back to folder matching")}</button></div>
    </div>
  {/if}
</section>

<style>
  .import-existing{background:#fff;border:1px solid #cbd5de;padding:1.5rem;margin:1rem 0}
  .heading{display:flex;justify-content:space-between;align-items:start;gap:1rem;flex-wrap:wrap}
  .steps{display:flex;gap:1rem;list-style:none;padding:0;margin:1rem 0;flex-wrap:wrap;font-size:.85rem;color:var(--muted, #596b7b)}
  .steps li[aria-current=step]{color:var(--link, #173f79);font-weight:700}
  .step-body{margin-top:1rem}
  .section-heading{display:flex;align-items:center;justify-content:space-between;gap:1rem;flex-wrap:wrap}
  .matching{display:flex;align-items:center;gap:.8rem;flex-wrap:wrap}
  .row{border-top:1px solid #dce3e9;padding:1rem 0}
  .row-head{display:flex;align-items:center;gap:.8rem;flex-wrap:wrap}
  .check{display:flex;gap:.5rem;align-items:center;font-weight:600}
  .check input{width:auto}
  .skip-tag{font-size:.8rem;color:var(--muted, #596b7b);border:1px solid #cbd5de;border-radius:3px;padding:.1rem .4rem}
  .lookup-results{list-style:none;margin:.5rem 0;padding:0;max-width:620px}
  .lookup-results button{width:100%;text-align:left;margin-bottom:.4rem}
  .actions{display:flex;gap:.6rem;flex-wrap:wrap;margin-top:1rem}
  .collection{list-style:none;margin:0 0 1rem;padding:0}
  .collection li{border-bottom:1px solid #dce3e9}
  .collection button{width:100%;display:flex;align-items:center;justify-content:space-between;text-align:left;border:0;border-radius:0;gap:.8rem;padding:1rem .5rem}
  @media(max-width:700px){.import-existing{padding:1rem}}
</style>
