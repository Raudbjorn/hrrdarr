<script lang="ts">
  import { realtimeHub, refreshOn } from './lib/realtime';
  import { confirmAction } from './lib/confirm-dialog.ts';
  import { provideLanguage } from './lib/i18n';
  import MediaFilesPanel from './lib/MediaFilesPanel.svelte';
  import MovieRenamePreviewPanel from './lib/MovieRenamePreviewPanel.svelte';
  import SeasonEditor, {type SeasonChoices} from './lib/SeasonEditor.svelte';
  import TvSearchGroups from './lib/TvSearchGroups.svelte';
  import SeriesRenamePanel from './lib/SeriesRenamePanel.svelte';
  import ReleaseProfilesPanel from './lib/ReleaseProfilesPanel.svelte';
  import DelayProfilesPanel from './lib/DelayProfilesPanel.svelte';
  import RevisionPolicyPanel from './lib/RevisionPolicyPanel.svelte';
  import RootFoldersPanel from './lib/RootFoldersPanel.svelte';
  import ImportPolicyPanel from './lib/ImportPolicyPanel.svelte';
  import RecycleBinPanel from './lib/RecycleBinPanel.svelte';
  import MetadataConsumers from './lib/MetadataConsumers.svelte';
  import MetadataOptionsPanel from './features/settings/MetadataOptionsPanel.svelte';
  import NotificationsPanel from './lib/NotificationsPanel.svelte';
  import ImportListsPanel from './lib/ImportListsPanel.svelte';
  import TagsPanel from './lib/TagsPanel.svelte';
  import LibraryTagsPanel from './lib/LibraryTagsPanel.svelte';
  import CreateTags from './lib/CreateTags.svelte';
  import type { UiSettings, LibraryFilterPreset, LibraryLayout, LibrarySavedFilter, LibrarySort, MetadataRefreshTarget } from './lib/api.generated';
  import {extraColumns} from './lib/display';
  import {
    LIBRARY_EDITOR_CHUNK_SIZE,
    LIBRARY_SEASON_CHUNK_SIZE,
    formatBulkPartialFailure,
    runChunked,
  } from './lib/bulk-runner';
  import {
    effectiveColumns,
    loadLibraryViewOptions,
    overviewColumnsFor,
    saveLibraryViewOptions,
    type LibraryViewOptions,
  } from './lib/library-index-state';
  import { showTimesIn } from './lib/instant';
  import { createMetadataCommand, type Result as UiResult } from './lib/api';
  import UiSettingsPanel from './lib/UiSettingsPanel.svelte';
  import SystemDiagnostics from './lib/SystemDiagnostics.svelte';
  import MovieDiscovery from './lib/MovieDiscovery.svelte';
  import TvMetadataSource from './lib/TvMetadataSource.svelte';
  import LibraryRemoval from './lib/LibraryRemoval.svelte';
  import LibraryMoves from './lib/LibraryMoves.svelte';
  import LibraryList from './lib/LibraryList.svelte';
  import LibraryStatisticsPanel from './lib/LibraryStatisticsPanel.svelte';
  import { AVAILABILITIES, landsAuthorizationAnswer } from './lib/import-list-draft';
  import { landsNotificationAnswer } from './lib/notification-draft';
  import EpisodePreset from './lib/EpisodePreset.svelte';
  import AddSeasonPicker from './lib/AddSeasonPicker.svelte';
  import TitleHistoryTab from './features/library/TitleHistoryTab.svelte';
  import TitleDetailHeader from './features/library/TitleDetailHeader.svelte';
  import SeriesSeasonAccordions, { type SeasonSearchGroupState } from './features/library/SeriesSeasonAccordions.svelte';
  import MovieDetailTabs, { type MovieDetailTab, type MovieSearchRequest } from './features/library/MovieDetailTabs.svelte';
  import { movieExternalLinks, seriesExternalLinks } from './lib/detail-links';
  import {
    chunkIds,
    fetchSeasonContinuation,
    fetchSeriesEpisodePages,
    mergeSeasonEpisodes,
    refreshSeriesEpisodeCoverage,
  } from './lib/series-seasons';
  import type { EpisodeMonitoringPreset, LibrarySeasonInput, MovieFacts, SearchMode } from './lib/api.generated';
  import LookupResults from './lib/LookupResults.svelte';
  import {changedSettings, type TitleSettings} from './lib/title-settings';
  import LibraryDestination from './lib/LibraryDestination.svelte';
  import { addOptions, finishAdd } from './lib/add-options';
  import { rememberRoot } from './lib/library-root';
  import { editLibrary, findLibraryByExternalId, saveSelectedSeasons } from './lib/api';
  import { unknownTagWrite } from './lib/tag-draft';
  import { onMount, tick, untrack } from 'svelte';
  import WorkspaceNav from './lib/WorkspaceNav.svelte';
  import ReceiptPanel from './lib/ReceiptPanel.svelte';
  import SettingsIndex from './lib/SettingsIndex.svelte';
  import SetupWizard from './lib/SetupWizard.svelte';
  import NotFound from './lib/NotFound.svelte';
  import { targetLabel as namedTarget } from './lib/target-label';
  import { parseHash, hashFor, importRootHash, libraryHash, SETTINGS_INDEX_HASH, SETTINGS_SECTIONS, type Route, type ViewId } from './lib/routes';
  import { findConflictingLibraryItem, findLibraryItemBySlug } from './lib/library-lookup';
  import { unresolvedWrites } from './lib/unresolved-writes';
  import UnresolvedWriteBanner from './lib/UnresolvedWriteBanner.svelte';
  import type { CollectionMovie, MovieCollection, QualityProfilePage, Episode, LibraryItem, LibraryPage, LibraryPatch, LibraryUpdate, LookupResult, MediaDomain, MediaTarget, SeriesType, MinimumAvailability } from './lib/api.generated';
  import type { SettingsWriteState } from './lib/api';
  import { listQualityProfiles, listLibrary, getLibrary, lookupLibrary, addLibrary, updateLibrary, listEpisodes, listSeasonEpisodes, monitorEpisode, monitorEpisodes, EPISODE_MONITOR_BATCH_SIZE } from './lib/api';
  import RssPanel from './lib/RssPanel.svelte';
  import ConfirmModal from './lib/ConfirmModal.svelte';
  import { adjacentItem, classifyShortcut, findSaveButton, isEditableTarget } from './lib/shortcuts';
  import { isColorImpairedFor } from './lib/color-impaired';
  import TitlePicker from './lib/TitlePicker.svelte';
  import EpisodeDialog from './lib/EpisodeDialog.svelte';
  import ReleaseSearchPanel from './lib/ReleaseSearchPanel.svelte';
  import ImportPanel from './lib/ImportPanel.svelte';
  import InteractiveImportModal from './lib/InteractiveImportModal.svelte';
  import type { InteractiveImportOwnerContext } from './lib/interactive-import-state';
  import DownloadedScanPanel from './lib/DownloadedScanPanel.svelte';
  import ProviderPanel from './lib/ProviderPanel.svelte';
  import HealthPanel from './lib/HealthPanel.svelte';
  import SystemStatusPanel from './lib/SystemStatusPanel.svelte';
  import SystemTasks from './lib/SystemTasks.svelte';
  import BackupPanel from './lib/BackupPanel.svelte';
  import GeneralSettingsPanel from './lib/GeneralSettingsPanel.svelte';
  import HistoryPanel from './lib/HistoryPanel.svelte';
  import ActivityPanel from './lib/ActivityPanel.svelte';
  import BlocklistPanel from './lib/BlocklistPanel.svelte';
  import FolderScan from './lib/FolderScan.svelte';
  import MetadataRefreshPanel from './lib/MetadataRefreshPanel.svelte';
  import MovieFactsPanel from './lib/MovieFactsPanel.svelte';
  import MovieFileStatus from './lib/MovieFileStatus.svelte';
  import { calendarClock, episodeAirDate, parseLocalDate } from './lib/calendar-view';
  import QualityDefinitionsPanel from './lib/QualityDefinitionsPanel.svelte';
  import QualityProfilesPanel from './lib/QualityProfilesPanel.svelte';
  import NamingPanel from './lib/NamingPanel.svelte';
  import CustomFormatPanel from './lib/CustomFormatPanel.svelte';
  import ImportExistingLibraryPanel from './lib/ImportExistingLibraryPanel.svelte';
  import WantedPanel from './lib/WantedPanel.svelte';
  import CalendarPanel from './lib/CalendarPanel.svelte';
  import CollectionsPanel from './lib/CollectionsPanel.svelte';
  import AutoTaggingPanel from './lib/AutoTaggingPanel.svelte';
  const { initialSettings, account }: {
    initialSettings: UiResult<UiSettings>;
    account?: { username: string; session: boolean; renamed: (username: string) => void; logout: () => void; logoutEverywhere: () => void; signIn?: () => void };
  } = $props();
  let colorImpairedDomains = $state(untrack(() => initialSettings.ok ? initialSettings.data.color_impaired_domains ?? [] : []));
  let preferences = $state(untrack(() => initialSettings.ok ? initialSettings.data.library : null));
  // Panels keep live state across nav switches (hidden, not unmounted), so each mounts lazily on
  // first visit rather than eagerly holding scan permits or polling before the user opens it.
  let visited = $state<Partial<Record<ViewId, boolean>>>({});
  let rssDomain = $state<MediaDomain>('tv');
  let healthSettingsRequest = $state<{ domain: MediaDomain; nonce: number } | null>(null);
  let healthSettingsNonce = 0;
  let healthNavigation = $state('');
  // A scan link opens that scan in the library view; it never starts or retries anything.
  let scanRequest = $state<{ domain: MediaDomain; id: string; nonce: number } | null>(null);
  let scanNonce = 0;
  let scanSection: HTMLElement;
  function openHealthSettings(domain: MediaDomain) {
    healthSettingsRequest = { domain, nonce: ++healthSettingsNonce };
    healthNavigation = `Opening ${domain} completed-download settings…`;
    navigate('providers');
  }
  let providerVersion = $state(0);
  let activityWrite = $state<SettingsWriteState>('idle');
  let indexersWrite = $state<SettingsWriteState>('idle');
  let downloadClientsWrite = $state<SettingsWriteState>('idle');
  let legacyProvidersWrite = $state<SettingsWriteState>('idle');
  const providerWrite = $derived<SettingsWriteState>(
    indexersWrite === 'busy' || downloadClientsWrite === 'busy' || legacyProvidersWrite === 'busy'
      ? 'busy'
      : indexersWrite === 'uncertain' || downloadClientsWrite === 'uncertain' || legacyProvidersWrite === 'uncertain'
        ? 'uncertain'
        : 'idle',
  );
  let cdhWrite = $state<SettingsWriteState>('idle');
  let searchTarget: MediaTarget | null = $state(null);
  let view = $state<ViewId | 'settings-index' | 'not-found'>('library'), notFoundPath = $state('');
  let route = $state<Route>({kind:'view',view:'library'});
  let acceptedHash = '', navigation = 0;
  let importPanel = $state<ReturnType<typeof ImportExistingLibraryPanel>>();
  let importHref = $state(hashFor('import-existing'));
  let content: HTMLElement;
  let settingsDirty = $state(false);
  let detailTab = $state<'overview' | 'history'>('overview');
  let movieTab = $state<MovieDetailTab>('files');
  let movieSearchRequest = $state<MovieSearchRequest | null>(null);
  let movieSearchCounter = 0;
  let movieFacts = $state<MovieFacts | null>(null);
  let tvSearchGroups = $state<ReturnType<typeof TvSearchGroups>>();
  let tvSearchGroupState = $state<SeasonSearchGroupState>({ ready: false, busy: false, hasPending: false, activeSeasons: [], activeSeries: false });
  function startMovieSearch(mode: SearchMode) {
    movieTab = 'search';
    movieSearchRequest = { mode, nonce: ++movieSearchCounter };
  }
  // The detail unmounts while paging through a series. Keep its draft with the owner.
  let seasonChoices = $state<SeasonChoices>({});
  const seasonDirty = $derived(Object.values(seasonChoices).some(Boolean));
  const labels: Partial<Record<ViewId,string>> = {
    events:'System events',logs:'Application logs','update-logs':'Update logs',updates:'Updates',
    statistics:'Statistics', tasks:'System tasks', setup:'Setup', providers:'Providers',
    ...Object.fromEntries(SETTINGS_SECTIONS.map(s=>[s.view,s.label])),
    'import-existing':'Import existing', calendar:'Calendar', collections:'Collections', discover:'Discover movies',
    'wanted-missing':'Missing', 'wanted-cutoff':'Cutoff unmet', activity:'Queue',
    blocklist:'Blocklist', history:'History', status:'System status', health:'Health', backup:'Backup', rss:'RSS'
  };
  const title = $derived.by(() => {
    if (route.kind==='receipt') return 'Download receipt';
    if (view==='settings-index') return 'Settings';
    if (view==='not-found') return 'Page not found';
    if (view!=='library') return labels[view] ?? 'Library';
    if (adding) return domain==='movies'?'Add movie':'Add series';
    if (selected) return `${selected.translated_title ?? selected.title} · ${tr(domain==='tv'?'TV':'Movies')}`;
    return domain==='movies'?'Movies':'TV series';
  });
  function showView(next: ViewId | 'settings-index' | 'not-found') {
    if (next !== 'settings-index' && next !== 'not-found') {
      visited[next] = true;
    }
    if(next!=='library')episodeDialog=null;
    view = next;
  }
  async function focusHeading() {
    await tick();
    const heading = [...content.querySelectorAll('h1')].find(el=>!el.closest('[hidden]'));
    if (heading) { heading.tabIndex=-1; heading.focus(); }
  }
  let quickDialog: HTMLDialogElement;
  let singleKeys = $state(true);
  let quick: TitlePicker;
  async function quickAdd(scope: MediaDomain, query: string) {
    if (libraryLocked || !await transition('#/add/' + scope, true)) return;
    term = query;
    await search();
  }
  function shortcut(event: KeyboardEvent) {
    const action = classifyShortcut(event, {
      singleKeys, inEditable: isEditableTarget(event.target),
      dialogOpen: !!document.querySelector('dialog[open], [role="alertdialog"]'),
      onDetailPage: view === 'library' && !!selectionOwner,
    });
    if (!action) return;
    if (action === 'save') {
      const {button, matched} = findSaveButton(event.target, content);
      if (matched) event.preventDefault();
      button?.click();
      return;
    }
    event.preventDefault();
    if (action === 'help') quickDialog.showModal();
    else if (action === 'search') quick.focus();
    else if (action === 'scroll-top' || action === 'scroll-bottom') window.scrollTo(0, action === 'scroll-top' ? 0 : document.body.scrollHeight);
    else if (selectionOwner && page) {
      const item = adjacentItem(page.items, selectionOwner.id, action === 'detail-prev' ? 'prev' : 'next');
      if (item) void transition(libraryHash(domain, item.id));
    }
  }
  type PanelTarget = { view: 'collections'; id: number } | { view: 'autotagging'; domain: MediaDomain; id: number };
  async function transition(hash: string, replaceAdd = false, panel?: PanelTarget): Promise<boolean> {
    const request = ++navigation;
    const owner = selectionOwner, sourceDomain = domain, sourceAdd = adding;
    const current = () => request === navigation && owner === selectionOwner && sourceDomain === domain && sourceAdd === adding;
    const parsed = parseHash(hash);
    // Returning from another workspace resumes its draft. Home within Library closes the detail.
    const next:Route = view==='library' && parsed.kind==='view' && parsed.view==='library' ? {kind:'collection',domain} : parsed;
    if (next.kind==='collection'||next.kind==='detail'||next.kind==='detail-slug'||next.kind==='add') {
      const returning = next.kind==='collection' && next.domain===domain && (selectionOwner || view!=='library');
      const nextId = next.kind==='detail' ? next.id : null;
      const changesOwner = next.kind==='detail-slug' || next.domain!==domain || nextId!==(selectionOwner?.id??null);
      const closeAdd = adding && (replaceAdd || next.kind!=='add' || next.domain!==domain);
      if ((changesOwner || closeAdd || (next.kind==='add' && !adding)) && libraryLocked) {
        notice='A library change was still in progress, so this page stayed open. Try again when it has finished.';
        return false;
      }
      if (closeAdd && (choice || term) && (!await confirmAction('Discard the current add form?') || !current())) return false;
      if (changesOwner && settingsDirty && (!await confirmAction('Discard unsaved library settings?') || !current())) return false;
      if (changesOwner && seasonDirty && (!await confirmAction('Discard unsaved season changes?') || !current())) return false;
      if (changesOwner && !await admitFileOwner(next.domain,nextId)) return false;
      if (!current() || ((changesOwner || closeAdd) && libraryLocked)) return false;
      if (changesOwner) {
        settingsDirty=false; seasonChoices={}; episodeDescending=false; detailTab='overview';
        movieTab='files'; movieSearchRequest=null; movieFacts=null;
        seriesPageLimitIndex=0; continuedSeasons=new Map();
        tvSearchGroupState={ ready: false, busy: false, hasPending: false, activeSeasons: [], activeSeries: false };
        selectionOwner=null; selected=null; fileTarget=null; searchTarget=null;
        ++detailVersion; detailLoading=false; episodes=[]; episodeId=null;
        notice=''; error='';
        if (next.domain!==domain) changeDomain(next.domain);
      }
      if (closeAdd || (next.kind==='add' && !adding)) {
        ++searchVersion; searching=false; results=[]; choice=null; term='';
        searched=false; resetDestination();
      }
      adding=next.kind==='add';
      showView('library');
      if (returning && !loading) void load(page?.offset ?? 0);
      if (next.kind==='detail' && (changesOwner || (!selected && !detailLoading))) void select(next.id);
      if (next.kind==='detail-slug') void selectBySlug(next.domain, next.slug);
    } else if (next.kind==='import-root' || (next.kind==='view' && next.view==='import-existing')) {
      if (importPanel && !await importPanel.openRoot(next.kind==='import-root' ? next : null)) return false;
      if (request !== navigation) return false;
      importHref=next.kind==='import-root' ? importRootHash(next.domain, next.id) : hashFor('import-existing');
      showView('import-existing');
    } else if (next.kind==='receipt') {
      view='activity';
    } else if (next.kind==='scan') {
      // A new tab starts on the default library; follow the link's unless a title or form is open.
      if (next.domain!==domain && !selectionOwner && !adding && !libraryLocked) changeDomain(next.domain);
      scanOpen=true;
      scanRequest={domain:next.domain,id:next.id,nonce:++scanNonce};
      showView('library');
    } else if (next.kind==='view') {
      showView(next.view);
    } else if (next.kind==='settings-index') {
      showView('settings-index');
    } else {
      notFoundPath=next.path;
      showView('not-found');
    }
    // Mount-only panels need their target before Svelte flushes. Each accepted
    // navigation replaces any target left by a superseded, not-yet-mounted view.
    collectionTarget = panel?.view === 'collections' ? panel.id : null;
    autoTagTarget = panel?.view === 'autotagging' ? { domain: panel.domain, id: panel.id } : null;
    route=next;
    acceptedHash=hash;
    if(location.hash!==hash) history.pushState(null,'',hash);
    // The scan panel is far below the page heading.
    if (next.kind==='scan') void tick().then(()=>scanSection.focus());
    else void focusHeading();
    return true;
  }
  async function applyHash() {
    const result = transition(location.hash);
    const request = navigation;
    if (!await result && request === navigation) history.replaceState(null,'',acceptedHash || '#/');
  }
  function follow(event: MouseEvent) {
    if (event.defaultPrevented || event.button!==0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    const link=event.target instanceof Element ? event.target.closest<HTMLAnchorElement>('a[href^="#/"]') : null;
    if (!link || link.target || link.hasAttribute('download')) return;
    event.preventDefault();
    transition(link.hash);
  }
  function navigate(next: ViewId | 'settings-index') {
    return transition(next==='settings-index' ? SETTINGS_INDEX_HASH : hashFor(next));
  }
  let profileTabVisited = $state({ delay: false, release: false });
  let profileSection = $state<'quality' | 'delay' | 'release'>('quality');
  let delayWrites = $state<Record<MediaDomain, SettingsWriteState>>({ tv: 'idle', movies: 'idle' });
  let delayUsageVersion = $state({ tv: 0, movies: 0 });
  let delayRequest = $state<{ domain: MediaDomain; id?: number; nonce: number } | null>(null);
  let delayNonce = 0;
  async function openDelay(scope: MediaDomain, id?: number) {
    if (!await navigate('profiles')) return;
    profileTabVisited.delay = true;
    profileSection = 'delay';
    delayRequest = { domain: scope, id, nonce: ++delayNonce };
  }
  let releaseWrites = $state<Record<MediaDomain, SettingsWriteState>>({ tv: 'idle', movies: 'idle' });
  let releaseUsageVersion = $state({ tv: 0, movies: 0 });
  let releaseRequest = $state<{ domain: MediaDomain; id?: number; nonce: number } | null>(null);
  let releaseNonce = 0;
  async function openRelease(scope: MediaDomain, id?: number) {
    if (!await navigate('profiles')) return;
    profileTabVisited.release = true;
    profileSection = 'release';
    releaseRequest = { domain: scope, id, nonce: ++releaseNonce };
  }
  let autoTagTarget = $state<{ domain: MediaDomain; id: number } | null>(null), collectionTarget = $state<number | null>(null);
  function openPanel(panel: PanelTarget) {
    void transition(hashFor(panel.view), false, panel);
  }
  function openAutoTag(domain: MediaDomain, id: number) { openPanel({ view: 'autotagging', domain, id }); }
  function openCollection(id: number) { openPanel({ view: 'collections', id }); }
  let tagVersions = $state({ tv: 0, movies: 0 });
  let tagWrites=$state<Record<MediaDomain,SettingsWriteState>>({tv:'idle',movies:'idle'}), assignmentWrites=$state<Record<MediaDomain,SettingsWriteState>>({tv:'idle',movies:'idle'});
  let creationIds=$state<number[]>([]), creationReady=$state(true), creationUncertain=$state(false);
  function tagsSaved(items:LibraryItem[]) {
    // A tag read can finish after a monitoring edit. Only merge the scoped tag facts.
    const merge=(item:LibraryItem)=>{
      const saved=items.find(row=>row.media_type===item.media_type && row.id===item.id);
      return saved ? {...item,tag_ids:saved.tag_ids} : item;
    };
    if(page)page={...page,items:page.items.map(merge)};
    if(selected)selected=merge(selected);
  }
  async function reconcileCreation(){if(!choice||saving)return;++importReadEpoch;saving=true;const result=await findLibraryByExternalId(domain,choice.external_id);saving=false;if(!result.ok){error=result.error;return;}creationUncertain=false;if(result.data.items.length){adding=false;choice=null;await load();await transition(libraryHash(domain,result.data.items[0].id));notice='Existing library item loaded. Review its tags before changing them.';}else notice='No matching library item found. Review the retained creation draft before retrying.';}
  let qualityCatalogVersions = $state({tv:0,movies:0});
  let profileWrites = $state<Record<MediaDomain,SettingsWriteState>>({tv:'idle',movies:'idle'}), qualityWrites = $state<Record<MediaDomain,SettingsWriteState>>({tv:'idle',movies:'idle'});
  $effect(() => {
    const scope = domain;
    unresolvedWrites.sync(creationUncertain, {
      key: 'library:create',
      kind: 'library',
      summary: `Add ${scope === 'tv' ? 'series' : 'movie'} outcome unknown.`,
      routeHash: `#/add/${scope}`,
      onReconcile: async () => { if (await transition(`#/add/${scope}`)) await reconcileCreation(); },
    });
    unresolvedWrites.sync(indexersWrite === 'uncertain', {
      key: 'settings:indexers',
      kind: 'settings',
      summary: 'Indexer settings write outcome unknown.',
      routeHash: hashFor('indexers'),
    });
    unresolvedWrites.sync(downloadClientsWrite === 'uncertain', {
      key: 'settings:download-clients',
      kind: 'settings',
      summary: 'Download client settings write outcome unknown.',
      routeHash: hashFor('download-clients'),
    });
    unresolvedWrites.sync(legacyProvidersWrite === 'uncertain', {
      key: 'settings:providers',
      kind: 'settings',
      summary: 'Provider or indexer settings write outcome unknown.',
      routeHash: hashFor('providers'),
    });
    unresolvedWrites.sync(activityWrite === 'uncertain', {
      key: 'settings:activity',
      kind: 'settings',
      summary: 'Activity queue write outcome unknown.',
      routeHash: hashFor('activity'),
    });
    unresolvedWrites.sync(cdhWrite === 'uncertain', {
      key: 'settings:download-handling',
      kind: 'settings',
      summary: 'Completed-download handling or refresh schedule write outcome unknown.',
      routeHash: hashFor('providers'),
    });
    unresolvedWrites.sync(fileWrite === 'uncertain', {
      key: 'library:files',
      kind: 'library',
      summary: 'Media file write outcome unknown.',
      routeHash: fileTarget ? libraryHash(fileTarget.domain, fileTarget.id) : libraryHash(scope),
    });
    unresolvedWrites.sync(manualWrite === 'uncertain', {
      key: 'import:manual',
      kind: 'import',
      summary: 'Manual import write outcome unknown.',
      routeHash: hashFor('library'),
      onReconcile: () => { manualOpen = true; },
    });
    unresolvedWrites.sync(scanWrite === 'uncertain', {
      key: 'import:scan',
      kind: 'import',
      summary: 'Downloaded scan write outcome unknown.',
      routeHash: hashFor('library'),
      onReconcile: () => { scanOpen = true; },
    });
    for (const media of ['tv', 'movies'] as const) {
      const label = media === 'tv' ? 'TV' : 'Movie';
      unresolvedWrites.sync(tagWrites[media] === 'uncertain', {
        key: `settings:tags:${media}`,
        kind: 'settings',
        summary: `${label} tag write outcome unknown.`,
        routeHash: hashFor('tags'),
      });
      unresolvedWrites.sync(assignmentWrites[media] === 'uncertain', {
        key: `library:tag-assignment:${media}`,
        kind: 'library',
        summary: `${label} library tag assignment outcome unknown.`,
        routeHash: libraryHash(media),
        onReconcile: () => { tagsOpen = true; },
      });
      unresolvedWrites.sync(delayWrites[media] === 'uncertain', {
        key: `settings:delay-profiles:${media}`,
        kind: 'settings',
        summary: `${label} delay profile write outcome unknown.`,
        routeHash: hashFor('profiles'),
        onReconcile: () => { openDelay(media); },
      });
      unresolvedWrites.sync(releaseWrites[media] === 'uncertain', {
        key: `settings:release-profiles:${media}`,
        kind: 'settings',
        summary: `${label} release profile write outcome unknown.`,
        routeHash: hashFor('profiles'),
        onReconcile: () => { openRelease(media); },
      });
      unresolvedWrites.sync(profileWrites[media] === 'uncertain', {
        key: `settings:quality-profiles:${media}`,
        kind: 'settings',
        summary: `${label} quality profile write outcome unknown.`,
        routeHash: hashFor('profiles'),
      });
      unresolvedWrites.sync(qualityWrites[media] === 'uncertain', {
        key: `settings:quality-definitions:${media}`,
        kind: 'settings',
        summary: `${label} quality definitions write outcome unknown.`,
        routeHash: hashFor('qualities'),
      });
    }
  });
  let domain: MediaDomain = $state(untrack(() => preferences?.default_domain ?? 'tv')), page: LibraryPage | null = $state(null), selected: LibraryItem | null = $state(null);
  const display = $derived(preferences?.[domain].display);
  const appLanguage = $derived(preferences?.language ?? display?.language);
  const appTheme = $derived(preferences?.theme ?? display?.theme);
  const headerColor = $derived(preferences?.header_color ?? 'default');
  const tr = provideLanguage(() => appLanguage);
  $effect(() => { document.documentElement.lang = appLanguage ?? 'en'; });
  const clock = $derived(display && calendarClock(display));
  $effect.pre(() => showTimesIn(display));
  $effect(() => {
    const theme = appTheme;
    const media = matchMedia('(prefers-color-scheme: dark)');
    const apply = () => {
      if (theme === 'dark' || (theme === 'system' && media.matches)) document.documentElement.dataset.theme = 'dark';
      else delete document.documentElement.dataset.theme;
    };
    apply();
    media.addEventListener('change', apply);
    return () => { media.removeEventListener('change', apply); delete document.documentElement.dataset.theme; };
  });
  let layout=$state<LibraryLayout>('table');
  let preset=$state<LibraryFilterPreset>('all');
  let savedFilter=$state<LibrarySavedFilter|null>(null);
  let filter=$state(''), sort=$state<LibrarySort>('title'), descending=$state(false);
  let viewOptionsByDomain=$state<Record<MediaDomain, LibraryViewOptions>>({
    tv: loadLibraryViewOptions('tv'),
    movies: loadLibraryViewOptions('movies'),
  });
  const activeViewOptions = $derived(viewOptionsByDomain[domain]);
  function updateViewOptions(next: LibraryViewOptions) {
    const scope = domain;
    const prev = viewOptionsByDomain[scope];
    viewOptionsByDomain = { ...viewOptionsByDomain, [scope]: next };
    saveLibraryViewOptions(scope, next);
    const colsChanged = JSON.stringify(prev.columnsOverride) !== JSON.stringify(next.columnsOverride);
    const limitChanged = prev.pageSizeOverride !== next.pageSizeOverride;
    const overviewChanged = layout === 'overview' && JSON.stringify(overviewColumnsFor(scope, prev)) !== JSON.stringify(overviewColumnsFor(scope, next));
    if (colsChanged || limitChanged || overviewChanged) {
      void load(limitChanged ? 0 : page?.offset ?? 0);
    }
  }
  function resetView() {
    const defaults = preferences?.[domain];
    layout = defaults?.layout ?? 'table';
    sort = defaults?.sort ?? 'title';
    descending = defaults?.descending ?? false;
  }
  let currentUiSettings = $state.raw<UiResult<UiSettings>>(untrack(() => initialSettings));
  function applyPreferences(saved: UiSettings) {
    currentUiSettings = { ok: true, data: saved };
    colorImpairedDomains = saved.color_impaired_domains ?? [];
    preferences = saved.library;
    resetView();
    void load();
  }
  function libraryQuery() {
    const opts = viewOptionsByDomain[domain];
    const baseCols = extraColumns(effectiveColumns(domain, preferences?.[domain].display?.columns, opts));
    const mergedCols = layout === 'overview'
      ? [...new Set([...baseCols, ...overviewColumnsFor(domain, opts)])]
      : baseCols;
    return {
      q: filter,
      preset: preset !== 'all' ? preset : undefined,
      saved_filter: savedFilter?.id,
      filter_revision: savedFilter?.revision,
      sort,
      descending,
      columns: mergedCols.join(','),
      limit: opts.pageSizeOverride ?? preferences?.[domain].limit ?? 25,
    };
  }
  let rootId=$state<number|null>(null), newProfileId=$state<number|null>(null), rootLocked=$state(false);
  let newMonitored=$state(true), createFolder=$state(false), openSearch=$state(false);
  let options=$state(addOptions());
  let newAvailability=$state<MinimumAvailability>('released');
  let newPreset=$state<EpisodeMonitoringPreset | ''>('');
  let newSeasons=$state<LibrarySeasonInput[] | null>(null);
  let conflictingItem=$state<LibraryItem|null>(null), searchAddedId:number|null=null;
  let scanAdded=$state('');
  function consumeAddedScan() {
    if (!selected || scanAdded !== `${selected.media_type}:${selected.id}`) return false;
    scanAdded = '';
    return true;
  }
  let moveEditor = $state<ReturnType<typeof LibraryMoves>>();
  let removal = $state<ReturnType<typeof LibraryRemoval>>();
  let removing = $state(false);
  async function removed(count:number) {
    page=null;
    if (selectionOwner) await transition(libraryHash(domain));
    void load();
    notice = `Removed ${count} ${count===1?'title':'titles'} from the library.`;
  }
  let moveWriting = $state(false);
  let selectionFileWriting = $state(false);
  function moveSelection(ids:number[], owners:LibraryItem[]=page?.items ?? []){
    const items=owners.filter(item=>item.media_type===domain && ids.includes(item.id));
    if(items.length===ids.length)moveEditor?.choose(items);
  }
  let tagEditor = $state<ReturnType<typeof LibraryTagsPanel>>();
  async function editSelectionTags(ids:number[], owners:LibraryItem[]) {
    const scope=domain;
    tagsOpen=true;
    await tick();
    if (domain===scope) await tagEditor?.useSelection(ids, owners);
  }
  let selectedEpisodes = $state<number[]>([]);
  let manualOpen=$state(false), scanOpen=$state(false), tagsOpen=$state(false);
  let memberPolicy = $state<MovieCollection|null>(null), memberSearch = $state(false);
  async function addMember(policy: MovieCollection, movie: CollectionMovie) {
    if (!movie.tmdb_id || libraryLocked || !await transition('#/add/movies', true)) return;
    ++searchVersion; searching=false; results=[]; term=''; searched=false; error=''; notice='';
    void choose({media_type:'movies',external_id:movie.tmdb_id,title:movie.title,year:movie.year,
      imdb_id:null,overview:movie.overview,studio:null,status:movie.release_status,poster:movie.poster,library_id:null});
    memberPolicy=policy; memberSearch=policy.search_on_add;
    newAvailability=AVAILABILITIES.find(a=>a.value===policy.minimum_availability)?.value ?? 'released';
    creationIds=[...policy.tag_ids];
  }
  function resetDestination() {
    memberPolicy=null; memberSearch=false;
    path='';rootId=null;newProfileId=null;newMonitored=true;createFolder=false;
    newPreset='';newSeasons=null;newAvailability='released';
    openSearch=false;creationIds=[];creationReady=true;conflictingItem=null;
    options=addOptions();
  }
  let episodeDescending = $state(false);
  let episodes: Episode[] = $state([]), episodeTotal = $state(0), episodeId: number | null = $state(null);
  let episodeDialog = $state<{id:number; mode?:'automatic'} | null>(null);
  let seriesPageLimitIndex = 0;
  let continuedSeasons = new Map<number, number>();
  const currentEpisode = $derived(episodes.find(row=>row.id===episodeDialog?.id));
  async function loadSeriesEpisodes(
    seriesId: number,
    descending: boolean,
    isCurrent: () => boolean,
    preserveContinuations: ReadonlyMap<number, number> = new Map(),
    previousItems: readonly Episode[] = [],
  ) {
    const initial = await fetchSeriesEpisodePages({
      fetchPage: (offset, limit) => listEpisodes(seriesId, offset, descending, limit),
      isCurrent,
      startLimitIndex: seriesPageLimitIndex,
    });
    if (!initial.ok) return initial;
    seriesPageLimitIndex = initial.limitIndex;
    if (!preserveContinuations.size) return initial;
    const covered = await refreshSeriesEpisodeCoverage({
      initialItems: initial.items,
      initialTotal: initial.total,
      limitIndex: initial.limitIndex,
      continuedSeasons: preserveContinuations,
      previousItems,
      descending,
      fetchSeasonPage: (season, offset, limit) => listSeasonEpisodes(seriesId, season, offset, descending, limit),
      isCurrent,
    });
    if (covered.ok) seriesPageLimitIndex = covered.limitIndex;
    return covered;
  }
  async function loadMoreSeasonEpisodes(seasonNumber: number) {
    if (!selected || domain !== 'tv' || libraryLocked) return;
    const seriesId = selected.id;
    const version = detailVersion;
    const offset = episodes.filter(ep => ep.season === seasonNumber).length;
    ++importReadEpoch;
    const response = await fetchSeasonContinuation({
      fetchSeasonPage: (nextOffset, limit) => listSeasonEpisodes(seriesId, seasonNumber, nextOffset, episodeDescending, limit),
      initialOffset: offset,
      startLimitIndex: seriesPageLimitIndex,
      isCurrent: () => alive && version === detailVersion && selected?.id === seriesId,
    });
    if (!response.ok) {
      if (!response.aborted) error = response.error;
      return;
    }
    ++importReadEpoch;
    seriesPageLimitIndex = response.limitIndex;
    episodes = mergeSeasonEpisodes(episodes, response.items);
    const seasonLoaded = episodes.filter(ep => ep.season === seasonNumber).length;
    continuedSeasons.set(seasonNumber, Math.max(continuedSeasons.get(seasonNumber) ?? 0, seasonLoaded));
    episodeTotal = Math.max(episodeTotal, episodes.length);
  }
  let loading = $state(false), detailLoading = $state(false), saving = $state(false), error = $state(''), notice = $state('');
  let filePanel = $state<ReturnType<typeof MediaFilesPanel>>();
  let filePollVersion = $state(0);
  let pollError = $state('');
  let fileTarget = $state<{domain:MediaDomain;id:number;title:string}|null>(null);
  let fileWrite = $state<SettingsWriteState>('idle'), fileDirty = $state(false), fileDiscardVersion = $state(0);
  let manualWrite = $state<SettingsWriteState>('idle'), scanWrite = $state<SettingsWriteState>('idle');
  let importVersions = $state({tv:0,movies:0}), importSeen = $state({tv:0,movies:0});
  let importDetailOwner = $state<{domain:MediaDomain;id:number}|null>(null);
  let importReadEpoch = 0;
  let selectionOwner = $state<{domain:MediaDomain;id:number}|null>(null);
  let importRefreshing = $state(false), importRefreshError = $state('');
  let fileRefresh = $state<{domain:MediaDomain;id:number;version:number}>({domain:'tv',id:0,version:0});
  let movieFileVersion = $state({id:0,version:0});
  const fileRelatedWrite=$derived<SettingsWriteState>(manualWrite!=='idle'?manualWrite:scanWrite!=='idle'?scanWrite:saving?'busy':creationUncertain?'uncertain':assignmentWrites[domain]);
  const manualRelatedWrite=$derived<SettingsWriteState>(fileWrite!=='idle'?fileWrite:scanWrite!=='idle'?scanWrite:saving?'busy':creationUncertain?'uncertain':assignmentWrites.tv!=='idle'?assignmentWrites.tv:assignmentWrites.movies);
  const libraryLocked=$derived(removing || moveWriting || selectionFileWriting || rootLocked || saving || creationUncertain || assignmentWrites[domain]!=='idle' || fileWrite!=='idle' || manualWrite!=='idle' || scanWrite!=='idle');
  // Scan admission/control waits for other library writes; background scan effects rely on backend guards.
  const scanRelatedWrite=$derived<SettingsWriteState>(manualWrite!=='idle'?manualWrite:fileWrite!=='idle'?fileWrite:saving?'busy':creationUncertain?'uncertain':assignmentWrites[domain]);
  async function admitFileOwner(scope:MediaDomain,id:number|null): Promise<boolean> {
    if(fileWrite!=='idle')return false;
    if(!fileTarget || (fileTarget.domain===scope && fileTarget.id===id))return true;
    const request = navigation, target = fileTarget;
    if(fileDirty && !await confirmAction('Discard unsaved file metadata changes?'))return false;
    if(request !== navigation || target !== fileTarget || fileWrite !== 'idle')return false;
    ++fileDiscardVersion;fileDirty=false;return true;
  }
  function filesSaved(owner:{domain:MediaDomain;id:number}) {
    if(owner.domain==='movies')movieFileVersion={id:owner.id,version:movieFileVersion.version+1};
  }
  // A deletion removes file associations: reread library statistics and episode file state.
  function filesDeleted(owner:{domain:MediaDomain;id:number}) {
    importVersions={...importVersions,[owner.domain]:importVersions[owner.domain]+1};
    if(selectionOwner?.domain===owner.domain && selectionOwner.id===owner.id) {
      importDetailOwner=owner;
      if(owner.domain==='movies')filesSaved(owner);
    }
  }
  const tagRelatedWrites=$derived<Record<MediaDomain,SettingsWriteState>>({...assignmentWrites,[domain]:saving?'busy':creationUncertain?'uncertain':assignmentWrites[domain]});
  const tagRelatedWithDelay=$derived<Record<MediaDomain,SettingsWriteState>>({tv:delayWrites.tv!=='idle'?delayWrites.tv:tagRelatedWrites.tv,movies:delayWrites.movies!=='idle'?delayWrites.movies:tagRelatedWrites.movies});
  const tagRelatedWithProfiles=$derived<Record<MediaDomain,SettingsWriteState>>({tv:releaseWrites.tv!=='idle'?releaseWrites.tv:tagRelatedWithDelay.tv,movies:releaseWrites.movies!=='idle'?releaseWrites.movies:tagRelatedWithDelay.movies});
  const profileUsageVersion=$derived({tv:delayUsageVersion.tv+releaseUsageVersion.tv+providerVersion,movies:delayUsageVersion.movies+releaseUsageVersion.movies+providerVersion});
  const tagRelatedWithProviders=$derived<Record<MediaDomain,SettingsWriteState>>({tv:providerWrite!=='idle'?providerWrite:cdhWrite!=='idle'?cdhWrite:tagRelatedWithProfiles.tv,movies:providerWrite!=='idle'?providerWrite:cdhWrite!=='idle'?cdhWrite:tagRelatedWithProfiles.movies});
  const providerRelatedWrite=$derived(activityWrite!=='idle'?activityWrite:tagWrites.tv!=='idle'?tagWrites.tv:tagWrites.movies);
  const activityRelatedWrite=$derived(providerWrite!=='idle'?providerWrite:cdhWrite);
  let adding = $state(false), term = $state(''), results: LookupResult[] = $state([]), choice: LookupResult | null = $state(null), path = $state(''), searching = $state(false), searched = $state(false);
  let episodeOrder = $state('aired'), newEpisodeOrder = $state('aired');
  let seriesType = $state(''), seasonFolder = $state(''), sceneNumbering = $state(''), newItems = $state(''), availability = $state('');
  let profiles: QualityProfilePage | null = $state(null), profileId: number | null = $state(null), profilesLoading = $state(false), profilesError = $state('');
  let profileVersion = 0;
  let listVersion = 0, detailVersion = 0, searchVersion = 0, alive = true;
  const target: MediaTarget | null = $derived.by(() => selected ? domain === 'movies' ? {media_type:'movie',id:selected.id} : episodeId !== null && episodes.some(e => e.id === episodeId) ? {media_type:'episode',id:episodeId} : null : null);
  const targetHasFile = $derived.by(() => !selected ? false : domain === 'movies' ? selected.statistics.file_count > 0 : episodeId !== null && episodes.some(e => e.id === episodeId && e.has_file));
  const searchLabel = $derived.by(() => {
    if (!selected || !searchTarget) return '';
    const {title,year}=selected;
    const episode=episodes.find(e=>e.id===searchTarget!.id);
    return namedTarget(searchTarget,{title,year,episodes:episode&&searchTarget.media_type==='episode'?[{season:episode.season,number:episode.number,title:episode.title}]:[]});
  });
  const targetLabel = $derived.by(() => {
    if(!selected)return '';
    if(domain==='movies')return selected.year ? `${selected.title} (${selected.year})` : selected.title;
    const episode=episodes.find(e=>e.id===episodeId);
    return episode ? `${selected.title} S${String(episode.season).padStart(2,'0')}E${String(episode.number).padStart(2,'0')}: ${episode.title}` : '';
  });
  let importEditor = $state<ReturnType<typeof ImportPanel>>();
  let interactiveImport = $state<{ domain: MediaDomain; owner?: InteractiveImportOwnerContext | null; title?: string } | null>(null);
  function openInteractiveImport(owner?: InteractiveImportOwnerContext | null, modalTitle = '') {
    interactiveImport = { domain: owner?.domain ?? domain, owner: owner ?? null, title: modalTitle };
  }
  async function openImport(id:number|null) {
    episodeId=id;
    manualOpen=true;
    await tick();
    importEditor?.focusTarget();
  }
  let loadedSettings: TitleSettings = {};
  function fields(item: LibraryItem) { episodeOrder = item.settings.episode_order ?? 'aired'; profileId = item.settings.quality_profile_id; seriesType = item.settings.series_type ?? ''; seasonFolder = item.settings.season_folder === null ? '' : String(item.settings.season_folder); sceneNumbering = item.settings.use_scene_numbering === null ? '' : String(item.settings.use_scene_numbering); newItems = item.settings.monitor_new_items ?? ''; availability = item.settings.minimum_availability ?? ''; loadedSettings = titleSettings(); }
  // Track only writes that land during the current reads. A fresh read starts
  // with no overrides, so later changes from other clients remain observable.
  const pendingListEdits = new Map<number, {monitored:boolean; settings?:LibraryItem['settings']}>();
  let pendingDetailFlag:boolean|undefined;
  let bulkError=$state('');
  let bulkProgress=$state('');
  let bulkStopRequested=$state(false);
  async function load(offset = 0) {
    pendingListEdits.clear();
    const version = ++listVersion, scope = domain; loading = true; error = '';
    const result = await listLibrary(scope, offset, libraryQuery());
    if (!alive || version !== listVersion) return;
    loading = false;
    if (result.ok) {
      page={...result.data,items:result.data.items.map(item=>{
        const edit=pendingListEdits.get(item.id);
        return edit ? {...item,...edit} : item;
      })};
    } else {
      if (savedFilter) page = null;
      error = result.error;
    }
  }
  function applySavedFilter(next:LibrarySavedFilter|null) {
    savedFilter=next;
    if (next) preset='all';
    page=null;
    void load();
  }
  function applyPreset(next:LibraryFilterPreset) {
    preset=next;
    if (next!=='all') savedFilter=null;
    page=null;
    void load();
  }
  async function loadProfiles(offset = 0) {
    const version = ++profileVersion, scope = domain; profilesLoading = true; profilesError = '';
    const result = await listQualityProfiles(scope, offset);
    if (!alive || version !== profileVersion || scope !== domain) return;
    profilesLoading = false;
    if (result.ok) profiles = result.data; else profilesError = result.error;
  }
  let refreshingTitles = $state(false), stopRefresh = $state(false);
  let refreshProgress = $state(''), refreshError = $state('');
  async function refreshTitles(ids: number[], owners: LibraryItem[] = page?.items ?? []) {
    if (libraryLocked || refreshingTitles || !ids.length) return;
    const scope = domain;
    const titles = owners.filter(item => item.media_type === scope && ids.includes(item.id));
    if (titles.length !== ids.length || new Set(titles.map(t => t.id)).size !== ids.length) {
      refreshError = 'Selection changed. Reload the library before refreshing titles.';
      return;
    }
    refreshingTitles = true;
    stopRefresh = false;
    refreshError = '';
    let accepted = 0;
    for (const item of titles) {
      if (!alive || stopRefresh) break;
      refreshProgress = `Requesting ${scope === 'tv' ? 'TV' : 'movie'} metadata for ${item.title} (${accepted + 1} of ${titles.length})…`;
      const target: MetadataRefreshTarget = scope === 'tv'
        ? {media_type:scope, series_id:item.id}
        : {media_type:scope, movie_id:item.id};
      const result = await createMetadataCommand({target,priority:'normal'});
      const received = result.ok ? result.data?.target : null;
      if (!received || received.media_type !== scope ||
          (received.media_type === 'tv' ? received.series_id : received.movie_id) !== item.id) {
        const detail = result.ok ? 'Unexpected metadata command target.' : result.error;
        refreshError = `Stopped at ${item.title}. ${detail} Check that title’s metadata status before retrying. No automatic retry.`;
        break;
      }
      accepted++;
    }
    refreshProgress = `${accepted} of ${titles.length} ${scope === 'tv' ? 'TV' : 'movie'} metadata refresh requests confirmed. Open a title to check command status.`;
    refreshingTitles = false;
  }
  async function monitorTitles(
    ids: number[],
    patch: LibraryPatch | LibraryUpdate[],
    owners: LibraryItem[] = page?.items ?? [],
  ): Promise<{ ok: boolean; remainingIds?: number[] }> {
    const seasonEdit = Array.isArray(patch);
    if (seasonEdit && domain !== 'tv') return { ok: false };
    const settingsEdit = seasonEdit || Object.keys(patch).some(key => key !== 'monitored');
    if (libraryLocked || !ids.length || !page || (settingsEdit && (settingsDirty || seasonDirty || detailLoading)) ||
        !ids.every(id => owners.some(item => item.id === id && item.media_type === domain))) return { ok: false };
    ++importReadEpoch;
    const scope = domain;
    saving = true;
    error = '';
    notice = '';
    bulkError = '';
    bulkProgress = '';
    bulkStopRequested = false;
    // A lost or mismatched receipt can follow a committed season change.
    // Re-read the open owner without discarding a new draft or changing scope.
    async function reloadSeasonDetail() {
      if (seasonEdit && alive && domain === scope && !settingsDirty && !seasonDirty &&
          !detailLoading && selected && ids.includes(selected.id)) await select(selected.id);
    }

    function applyUpdatedRows(rows: LibraryItem[]) {
      const updated = new Map(rows.map(item => [item.id, item]));
      if (loading) for (const item of rows) {
        pendingListEdits.set(item.id, {
          ...pendingListEdits.get(item.id),
          monitored: item.monitored,
          ...(settingsEdit ? { settings: item.settings } : {}),
        });
      }
      if (detailLoading && selectionOwner && updated.has(selectionOwner.id))
        pendingDetailFlag = updated.get(selectionOwner.id)!.monitored;
      if (page) page = { ...page, items: page.items.map(item => updated.get(item.id) ?? item) };
      return updated;
    }

    const chunkSize = seasonEdit ? LIBRARY_SEASON_CHUNK_SIZE : LIBRARY_EDITOR_CHUNK_SIZE;
    if (ids.length <= chunkSize) {
      const result = seasonEdit ? await saveSelectedSeasons(patch) : await editLibrary(scope, { ids, patch });
      saving = false;
      if (!result.ok) {
        bulkError = result.error;
        await reloadSeasonDetail();
        if (scope !== domain) return { ok: false };
        if (result.status === undefined || result.status >= 500) {
          await load(page?.offset ?? 0);
          if (scope === domain && settingsEdit) {
            bulkError = `${result.error} The save may have completed. Check the selected titles before retrying.`;
          }
        }
        return { ok: false };
      }
      if (scope !== domain) return { ok: false };
      ++importReadEpoch;
      if (!Array.isArray(result.data) || result.data.length !== ids.length ||
          !ids.every(id => result.data.some(item => item?.id === id && item.media_type === scope))) {
        bulkError = 'The editor returned unexpected titles. Reload the library to verify the changes.';
        await reloadSeasonDetail();
        return { ok: false };
      }
      const updated = applyUpdatedRows(result.data);
      if (selected && updated.has(selected.id)) {
        if (settingsEdit) await select(selected.id);
        else selected = { ...selected, monitored: updated.get(selected.id)!.monitored };
      }
      if ((savedFilter || preset !== 'all') && scope === domain) await load();
      notice = seasonEdit ? `Saved seasons for ${result.data.length} selected series.` :
        settingsEdit && !patch.episode_monitor ? `Saved settings for ${result.data.length} selected titles.` : `Updated monitoring for ${result.data.length} selected titles.`;
      return { ok: true };
    }

    // Multi-batch chunked execution for selections above backend single-transaction limits.
    const noun = seasonEdit ? 'series' : 'titles';
    const allUpdated: LibraryItem[] = [];
    const run = seasonEdit
      ? await runChunked({
          items: patch,
          chunkSize: LIBRARY_SEASON_CHUNK_SIZE,
          isCurrent: () => alive && scope === domain,
          isCancelled: () => bulkStopRequested,
          onProgress: next => {
            bulkProgress = `Saving seasons batch ${next.activeChunk} of ${next.totalChunks} (${next.completedItems} of ${next.totalItems} series)…`;
          },
          execute: async chunk => {
            const res = await saveSelectedSeasons(chunk);
            if (!res.ok) return { ok: false, error: res.error, uncertain: res.status === undefined || res.status >= 500 };
            const expected = chunk.map(item => item.id);
            if (!Array.isArray(res.data) || res.data.length !== expected.length ||
                !expected.every(id => res.data.some(item => item?.id === id && item.media_type === scope))) {
              return { ok: false, error: 'The editor returned unexpected titles.', uncertain: true };
            }
            allUpdated.push(...res.data);
            applyUpdatedRows(res.data);
            return { ok: true, data: res.data };
          },
        })
      : await runChunked({
          items: ids,
          chunkSize: LIBRARY_EDITOR_CHUNK_SIZE,
          isCurrent: () => alive && scope === domain,
          isCancelled: () => bulkStopRequested,
          onProgress: next => {
            bulkProgress = `Saving batch ${next.activeChunk} of ${next.totalChunks} (${next.completedItems} of ${next.totalItems} titles)…`;
          },
          execute: async chunk => {
            const res = await editLibrary(scope, { ids: chunk, patch });
            if (!res.ok) return { ok: false, error: res.error, uncertain: res.status === undefined || res.status >= 500 };
            if (!Array.isArray(res.data) || res.data.length !== chunk.length ||
                !chunk.every(id => res.data.some(item => item?.id === id && item.media_type === scope))) {
              return { ok: false, error: 'The editor returned unexpected titles.', uncertain: true };
            }
            allUpdated.push(...res.data);
            applyUpdatedRows(res.data);
            return { ok: true, data: res.data };
          },
        });
    saving = false;
    bulkProgress = '';
    if (!alive || scope !== domain) return { ok: false };
    ++importReadEpoch;
    const updatedMap = new Map(allUpdated.map(item => [item.id, item]));
    if (selected && updatedMap.has(selected.id)) {
      if (settingsEdit) await select(selected.id);
      else selected = { ...selected, monitored: updatedMap.get(selected.id)!.monitored };
    }
    if ((savedFilter || preset !== 'all') && scope === domain) await load();
    if (run.failedChunks.length || run.cancelled) {
      bulkError = formatBulkPartialFailure(seasonEdit ? 'Saved seasons for' : 'Updated', noun, run);
      if (run.uncertain) await load(page?.offset ?? 0);
      await reloadSeasonDetail();
      const remainingIds = seasonEdit
        ? (run.remainingItems as LibraryUpdate[]).map(item => item.id)
        : (run.remainingItems as number[]);
      return { ok: false, remainingIds };
    }
    notice = seasonEdit
      ? `Saved seasons for ${allUpdated.length} selected series across ${run.succeeded.length} batches.`
      : settingsEdit && !patch.episode_monitor
        ? `Saved settings for ${allUpdated.length} selected titles across ${run.succeeded.length} batches.`
        : `Updated monitoring for ${allUpdated.length} selected titles across ${run.succeeded.length} batches.`;
    return { ok: true };
  }
  function changeDomain(next: MediaDomain) {
    filter='';preset='all';savedFilter=null;searchAddedId=null;bulkError='';bulkProgress='';
    domain=next; resetView(); ++profileVersion; profiles=null; profilesError=''; profilesLoading=false;
    ++searchVersion; page=null; adding=false; results=[]; choice=null;
    searching=false; searched=false; resetDestination(); void load();
  }
  async function selectBySlug(scope: MediaDomain, slug: string) {
    if (libraryLocked) return;
    const version = ++detailVersion;
    selectionOwner = { domain: scope, id: 0 };
    detailLoading = true;
    error = '';
    selected = null;
    const cached = page && domain === scope ? page.items : [];
    const lookup = await findLibraryItemBySlug(
      scope,
      slug,
      listLibrary,
      () => alive && version === detailVersion,
      cached,
    );
    if (lookup.aborted || !alive || version !== detailVersion) return;
    detailLoading = false;
    if (lookup.match) {
      await select(lookup.match.id);
    } else if (lookup.error) {
      error = lookup.error;
    } else {
      error = `No ${scope === 'tv' ? 'series' : 'movie'} matched slug "${slug}".`;
    }
  }
  async function select(id: number, descending = episodeDescending) {
    if(libraryLocked || !await admitFileOwner(domain,id))return;
    const sameSeriesSameOrder = selectionOwner?.domain === domain && selectionOwner.id === id && episodeDescending === descending;
    const preservedContinuations = sameSeriesSameOrder ? new Map(continuedSeasons) : new Map<number, number>();
    const priorEpisodes = sameSeriesSameOrder ? [...episodes] : [];
    if (!sameSeriesSameOrder) {
      seriesPageLimitIndex = 0;
      continuedSeasons = new Map();
    }
    episodeDialog=null;selectedEpisodes=[];selectionOwner={domain,id};searchTarget = null; movieFacts = null; const version = ++detailVersion, scope = domain; detailLoading = true; error = ''; episodeId = null; selected = null; episodes = [];
    pendingDetailFlag=undefined;
    const result = await getLibrary(scope, id);
    if (!alive || version !== detailVersion) return;
    if (!result.ok || result.data.id!==id || result.data.media_type!==scope) {
      detailLoading = false; selected = null;
      error = result.ok ? 'The requested library item did not match its address.' : result.error;
      return;
    }
    settingsDirty=false;
    selected = {...result.data,monitored:pendingDetailFlag??result.data.monitored}; fileTarget={domain:scope,id:selected.id,title:selected.title}; fields(selected); if (!profiles && !profilesLoading) void loadProfiles(); episodes = []; episodeTotal = 0; episodeDescending = descending;
    if (scope === 'tv') {
      const rows = await loadSeriesEpisodes(id, descending, () => alive && version === detailVersion, preservedContinuations, priorEpisodes);
      if (!alive || version !== detailVersion) return;
      if (rows.ok) {episodes = rows.items; episodeTotal = rows.total;} else if (!rows.aborted) error = rows.error;
    }
    detailLoading = false;
    if (searchAddedId===id && view==='library') {
      searchAddedId=null;
      if (scope === 'movies') {
        startMovieSearch('interactive');
      } else {
        const episode=episodes.find(item=>!item.has_file && item.monitored);
        searchTarget=episode?{media_type:'episode',id:episode.id}:null;
        if(!searchTarget)notice='Added to library. No monitored missing episode found.';
      }
    }
  }
  // A rename changes stored paths: reread detail and file lists without remounting the rename panel.
  function renamed() {
    if (!selected || fileTarget?.domain !== domain || fileTarget.id !== selected.id) return;
    ++importReadEpoch;
    importVersions={...importVersions,[domain]:importVersions[domain]+1};
    importDetailOwner={domain,id:selected.id};
    fileRefresh={domain,id:selected.id,version:fileRefresh.version+1};
  }
  async function search() {
    if(libraryLocked)return;const version = ++searchVersion, scope = domain; searching = true; searched = false; results = []; choice = null; error = '';
    const result = await lookupLibrary(scope, term);
    if (!alive || version !== searchVersion) return;
    searching = false; searched = result.ok;
    if (result.ok) results = result.data.filter(item => item.media_type === scope); else error = result.error;
  }
  let choiceHeading = $state<HTMLHeadingElement>();
  // The form replaces the result list, so it opens where the user is looking, and focus announces it.
  async function choose(result: LookupResult) {
    resetDestination(); newEpisodeOrder = 'aired'; choice = result;
    await tick();
    choiceHeading?.focus({preventScroll: true});
    choiceHeading?.scrollIntoView({block: 'start', behavior: 'instant'});
  }
  async function backToResults() {
    if (memberPolicy) {
      const id=memberPolicy.id;
      choice=null; adding=false; resetDestination(); openCollection(id);
      return;
    }
    const id = choice?.external_id;
    choice = null; conflictingItem = null;
    await tick();
    document.querySelector<HTMLButtonElement>(`.lookup-results [data-result="${id}"] button`)?.focus();
  }
  async function add() {
    if (!choice || libraryLocked || !creationReady || tagWrites[domain]!=='idle') return;
    const scope = domain, externalId = choice.external_id, version = searchVersion; ++importReadEpoch; saving = true; error = '';
    conflictingItem=null;
    const settings:LibraryPatch={tags:{mode:'replace',ids:creationIds},monitored:newMonitored};
    if(newProfileId!==null)settings.quality_profile_id=newProfileId;
    if(scope==='movies')settings.minimum_availability=newAvailability;
    if(scope==='tv'){
      if(newEpisodeOrder==='dvd')settings.episode_order='dvd';
      settings.series_type=options.seriesType;
      settings.season_folder=options.seasonFolder;
      if(newSeasons)settings.seasons=newSeasons;
      else if(newPreset)settings.episode_monitor=newPreset;
    }
    const actions=options;
    const result=await addLibrary(scope, externalId, path, settings,
      rootId===null?{}:{root_folder_id:rootId,create_folder:createFolder},
      memberPolicy ? {member_of:memberPolicy.id,search_on_add:memberSearch && newMonitored} : {});
    const outcome=result.ok ? await finishAdd(scope,result.data.id,actions,!!settings.monitored) : '';
    saving = false;
    if (!alive || scope !== domain || version !== searchVersion) return;
    if (result.ok) {
      if (rootId!==null) rememberRoot(scope,rootId);
      adding = false; choice = null;
      if (view==='library') {
        searchAddedId=openSearch?result.data.id:null;
        // A folder that already holds media is only connected to the title by a scan.
        scanAdded=rootId===null?'':`${scope}:${result.data.id}`;
        await transition(libraryHash(scope,result.data.id));
      }
      notice = rootId===null?'Added to library. Catalog only: the folder was not checked, and nothing can be imported until it exists.':'Added to library. Import folder checked.';
      if(outcome)notice+=` ${outcome}`;
      await load();
    }
    else {
      creationUncertain=unknownTagWrite(result);error = result.error;
      if(result.status===409) {
        const requested=path;
        const found=await findConflictingLibraryItem(
          scope,
          requested,
          listLibrary,
          () => alive && version===searchVersion && requested===path && scope===domain,
        );
        if(alive && version===searchVersion && requested===path && scope===domain)
          conflictingItem=found;
      }
    }
  }
  async function patch(patch: LibraryPatch) {
    if (!selected || libraryLocked) return;
    const item = selected, version = detailVersion; ++importReadEpoch; saving = true; error = ''; notice = '';
    const result = await updateLibrary(item.media_type, item.id, patch); saving = false;
    if (!alive || version !== detailVersion) return;
    if (!result.ok) {error = result.error; return;}
    if(patch.seasons)seasonChoices={};
    notice = 'Changes saved.'; await select(item.id); void load(page?.offset ?? 0);
  }
  async function monitorSelectedEpisodes(monitored:boolean) {
    if (!selected || domain!=='tv' || libraryLocked || detailLoading || !selectedEpisodes.length) return;
    const seriesId=selected.id, version=detailVersion, ids=[...new Set(selectedEpisodes)];
    if (!ids.every(id=>episodes.some(e=>e.id===id && e.series_id===seriesId))) {
      error='The episode list changed. Select episodes again.';
      selectedEpisodes=[];
      return;
    }
    ++importReadEpoch;
    saving=true; error=''; notice='';
    const batches = chunkIds(ids, EPISODE_MONITOR_BATCH_SIZE);
    let savedCount = 0;
    const confirmedIds = new Set<number>();
    for (const batch of batches) {
      const result = await monitorEpisodes(batch, monitored);
      if (!alive || version !== detailVersion) { saving = false; return; }
      if (!result.ok) {
        saving = false;
        selectedEpisodes = ids.filter(id => !confirmedIds.has(id));
        error = savedCount > 0
          ? `Saved monitoring for ${savedCount} episodes, then stopped: ${result.error} ${selectedEpisodes.length} episodes remain selected.`
          : result.error;
        return;
      }
      if (!Array.isArray(result.data) || batch.length !== result.data.length ||
          !batch.every(id => result.data.some(e => e?.id === id && e.series_id === seriesId && e.monitored === monitored))) {
        saving = false;
        selectedEpisodes = ids.filter(id => !confirmedIds.has(id));
        error = savedCount > 0
          ? `Saved monitoring for ${savedCount} episodes, then received an unexpected episode readback. Reload the title before continuing.`
          : 'Unexpected episode readback. Reload the title before continuing.';
        return;
      }
      const updated = new Map(result.data.map(e => [e.id, e]));
      episodes = episodes.map(e => updated.get(e.id) ?? e);
      for (const id of batch) confirmedIds.add(id);
      savedCount += batch.length;
    }
    saving = false;
    selectedEpisodes = [];
    notice = `Saved monitoring for ${savedCount} ${savedCount === 1 ? 'episode' : 'episodes'}.`;
  }
  async function monitor(episode: Episode) {
    if (libraryLocked) return;
    const version = detailVersion; ++importReadEpoch; saving = true; error = '';
    const result = await monitorEpisode(episode.id, !episode.monitored); saving = false;
    if (!alive || version !== detailVersion) return;
    if (result.ok) { episodes = episodes.map(item => item.id === episode.id ? result.data : item); notice = 'Episode monitoring saved.'; }
    else error = result.error;
  }
  const titleSettings = (): TitleSettings => domain === 'tv'
    ? {quality_profile_id: profileId, episode_order: episodeOrder, series_type: (seriesType || null) as SeriesType | null, season_folder: seasonFolder === '' ? null : seasonFolder === 'true', use_scene_numbering: sceneNumbering === '' ? null : sceneNumbering === 'true', monitor_new_items: (newItems || null) as 'all' | 'none' | null}
    : {quality_profile_id: profileId, minimum_availability: (availability || null) as MinimumAvailability | null};
  function saveSettings() {
    const change = changedSettings(loadedSettings, titleSettings());
    if (Object.keys(change).length) void patch(change);
    else {settingsDirty = false; notice = 'No settings changed.';}
  }
  function refreshAfterImport(event:{operationId:string;target:MediaTarget;owner:{domain:MediaDomain;id:number}|null}) {
    const scope=event.target.media_type==='movie'?'movies':'tv';
    const owner=event.owner ?? (scope==='movies'?{domain:scope,id:event.target.id}:domain==='tv' && selected && episodes.some(e=>e.id===event.target.id)?{domain:scope,id:selected.id}:null);
    // Legacy receipts lack a series owner; conservatively reread visible TV facts without inventing ownership.
    const refreshOwner=owner ?? (selectionOwner?.domain===scope?selectionOwner:null);
    importVersions={...importVersions,[scope]:importVersions[scope]+1};
    if(refreshOwner && selectionOwner?.domain===refreshOwner.domain && selectionOwner.id===refreshOwner.id) {
      importDetailOwner=refreshOwner;
      if(scope==='movies')filesSaved(refreshOwner);
    }
    if(fileTarget?.domain===scope && (!owner || fileTarget.id===owner.id))
      fileRefresh={domain:scope,id:fileTarget.id,version:fileRefresh.version+1};
  }
  // Same owner-scoped invalidation as manual import completion; null owners refresh conservatively.
  function refreshAfterScan(event:{domain:MediaDomain;owners:number[]|null}) {
    const scope=event.domain, owns=(id:number)=>event.owners===null || event.owners.includes(id);
    importVersions={...importVersions,[scope]:importVersions[scope]+1};
    if(selectionOwner?.domain===scope && owns(selectionOwner.id)) {
      importDetailOwner={...selectionOwner};
      if(scope==='movies')filesSaved(selectionOwner);
    }
    if(fileTarget?.domain===scope && owns(fileTarget.id))
      fileRefresh={domain:scope,id:fileTarget.id,version:fileRefresh.version+1};
  }
  $effect(() => {
    if(view==='library' && !libraryLocked && !loading && !detailLoading && !importRefreshing && !importRefreshError && importSeen[domain]!==importVersions[domain])
      untrack(()=>{void refreshImportObservations();});
  });
  const LIBRARY_POLL_MS = 10_000;
  function pollLibrary() {
    if (view==='library' && !document.hidden && !adding && !libraryLocked && !loading && !detailLoading &&
        !importRefreshing && !importRefreshError && importSeen[domain]===importVersions[domain]) {
      void refreshImportObservations(true);
    }
  }
  async function refreshImportObservations(background = false) {
    const scope=domain, revision=importVersions[scope], list=listVersion, detail=detailVersion, writes=importReadEpoch;
    const owner=background ? selected?.id ?? null : importDetailOwner?.domain===scope && selected?.id===importDetailOwner.id?selected.id:null;
    importRefreshing=true; importRefreshError='';
    const continuations = owner !== null && scope === 'tv' ? new Map(continuedSeasons) : new Map<number, number>();
    const priorEpisodes = owner !== null && scope === 'tv' ? [...episodes] : [];
    const [collection,item,rows,filesChanged]=await Promise.all([
      listLibrary(scope,page?.offset??0,libraryQuery()), owner===null?null:getLibrary(scope,owner),
      owner===null || scope!=='tv'?null:loadSeriesEpisodes(owner,episodeDescending,()=>alive && scope===domain && detail===detailVersion && writes===importReadEpoch,continuations,priorEpisodes),
      background && owner!==null ? filePanel?.pollFiles() : false,
    ]);
    if(!alive)return;
    importRefreshing=false;
    if(scope!==domain || (background && view!=='library') || libraryLocked || detailLoading || list!==listVersion || detail!==detailVersion || writes!==importReadEpoch)return;
    if(!collection.ok || (item && !item.ok) || (rows && !rows.ok)) {
      const reason=[collection,item,rows].flatMap(result=>result && !result.ok && !('aborted' in result && result.aborted)?[result.error]:[]).join(' ');
      if(background) pollError=reason; else importRefreshError=reason;
      return;
    }
    pollError='';
    if(filesChanged && scope==='movies') ++filePollVersion;
    page=collection.data; importSeen={...importSeen,[scope]:revision};
    if(owner!==null && selected?.id===owner && item?.ok) {
      // Refresh import observations without replacing local library settings or file drafts.
      selected = settingsDirty || seasonDirty
        ? {...selected,path:item.data.path,statistics:item.data.statistics,seasons:item.data.seasons ?? selected.seasons}
        : item.data;
      if (!settingsDirty && !seasonDirty) fields(item.data);
      if(rows?.ok){episodes=rows.items;episodeTotal=rows.total;if(episodeId!==null && !episodes.some(e=>e.id===episodeId))episodeId=null;}
      if(importVersions[scope]===revision)importDetailOwner=null;
    }
  }
  /** Opens the wizard once: only on a new installation, and never over a page someone asked for. */
  async function offerSetup() {
    if (!account || !initialSettings.ok || initialSettings.data.revision!==0 || !['','#','#/'].includes(location.hash)) return;
    const library = await Promise.all([listLibrary('tv'),listLibrary('movies')]);
    if (!alive || view!=='library' || adding || !['','#','#/'].includes(location.hash)) return;
    if (library.every(result=>result.ok && !result.data.total)) transition(hashFor('setup'));
  }
  onMount(() => {
    alive=true;
    resetView();
    // A MyAnimeList answer on the app root opens the import lists: their panel completes it once
    // and removes it from the address. No other view reads it.
    // An X answer (a longer state, never also a list answer) opens the notifications, whose panel
    // completes it the same way.
    if (landsNotificationAnswer(location.search, location.hash)) history.replaceState(history.state,'',location.pathname+location.search+hashFor('notifications'));
    if (landsAuthorizationAnswer(location.search, location.hash)) history.replaceState(history.state,'',location.pathname+location.search+hashFor('import-lists'));
    applyHash();
    if (!loading) void load();
    void offerSetup();
    const stopHub = account ? realtimeHub.start() : undefined;
    const unsubscribe = refreshOn(['series', 'movie', 'episode', 'episodefile', 'moviefile'], pollLibrary);
    const poll = window.setInterval(pollLibrary, LIBRARY_POLL_MS);
    window.addEventListener('hashchange',applyHash);
    return () => {
      stopHub?.(); unsubscribe(); window.clearInterval(poll);
      window.removeEventListener('hashchange',applyHash);
      alive=false; ++listVersion; ++detailVersion; ++searchVersion; ++profileVersion;
    };
  });
</script>

<svelte:head><title>{tr(title)} · hrrdarr</title></svelte:head>
<svelte:window onclick={follow} onkeydown={shortcut} />
<a class="skip" href="#library" onclick={(event)=>{event.preventDefault();content.focus();}}>{tr("Skip to content")}</a>
<header class="masthead" data-header-color={headerColor}>
  <a href="#/" class="brand">hrrdarr</a><span>{tr("Media library")}</span>
  <TitlePicker bind:this={quick} domains={['tv','movies']} chosen="" onadd={quickAdd}
    onpick={item => { if (item) void transition(libraryHash(item.media_type,item.id)); }} />
  <button aria-label={tr('Keyboard shortcuts')} aria-keyshortcuts="?" onclick={()=>quickDialog.showModal()}>?</button>
  {#if account}
    <div class="account"><span>{account.username}</span>{#if account.session}<button type="button" onclick={account.logout}>{tr("Sign out")}</button>{/if}</div>
  {/if}
</header>
<ConfirmModal />
<dialog bind:this={quickDialog} aria-label={tr('Keyboard shortcuts')}>
    <h2>{tr('Keyboard shortcuts')}</h2>
    <label><input type="checkbox" bind:checked={singleKeys}/>Enable single-key shortcuts</label>
    <p><kbd>s</kbd> {tr('Search series and movies')}</p>
    <p><kbd>?</kbd> {tr('Keyboard shortcuts')}</p>
    <p><kbd>Ctrl / Cmd + S</kbd> {tr('Save the current form')}</p>
    <p><kbd>Esc</kbd> {tr('Close this dialog')}</p>
    <p><kbd>Ctrl / Cmd + Home / End</kbd> {tr('Top or bottom of page')}</p>
    <p><kbd>[ / ]</kbd> {tr('Previous or next title on this page')}</p>
    <p><kbd>Enter</kbd> {tr('Confirm action')}</p>
  <button onclick={()=>quickDialog.close()}>>{tr('Close')}</button>
</dialog>
<div class="shell" class:color-impaired={isColorImpairedFor(colorImpairedDomains, view === 'library' ? domain : undefined)}>
<WorkspaceNav {route} {domain} {importHref} />
<main id="library" tabindex="-1" bind:this={content}>
  <UnresolvedWriteBanner onnavigate={transition} />
  {#if route.kind==='receipt'}
    <h1>{tr("Download receipt")}</h1>
    {#key route.id}<ReceiptPanel id={route.id} />{/key}
  {:else if ['backup','collections','general','history','profiles','qualities'].includes(view)}
    <h1>{tr(title)}</h1>
  {/if}
  {#if view === 'settings-index'}<SettingsIndex />{/if}
  {#if view === 'not-found'}<NotFound path={notFoundPath} />{/if}
  {#if view === 'rss'}<RssPanel {openDelay} initial={rssDomain} />{/if}
  {#if view === 'calendar'}<CalendarPanel {colorImpairedDomains} {preferences} onsettings={openDelay} />{/if}
  {#if visited.ui}<div hidden={view!=='ui'}><UiSettingsPanel initialSettings={currentUiSettings} onapply={applyPreferences} /></div>{/if}
  {#if view === 'statistics'}<LibraryStatisticsPanel />{/if}
  {#if view === 'discover'}<MovieDiscovery />{/if}
  {#if visited.metadatasource}<div hidden={view!=='metadatasource'}><TvMetadataSource /></div>{/if}
  {#if view === 'collections'}<CollectionsPanel onadd={addMember} target={collectionTarget} ontaken={()=>collectionTarget=null} />{/if}
  {#if view === 'autotagging'}<AutoTaggingPanel target={autoTagTarget} ontaken={()=>autoTagTarget=null} />{/if}
  {#if view === 'wanted-missing' || view === 'wanted-cutoff'}<WantedPanel kind={view === 'wanted-cutoff' ? 'cutoff' : 'missing'} onkind={(next) => navigate(next === 'cutoff' ? 'wanted-cutoff' : 'wanted-missing')} onsettings={openDelay} />{/if}
  {#if visited.indexers}<div hidden={view!=='indexers'}><ProviderPanel mode="indexers" active={view==='indexers'} {providerVersion} relatedWrite={providerRelatedWrite} {tagVersions} onwrite={state=>indexersWrite=state} onchange={()=>providerVersion++}/></div>{/if}
  {#if visited['download-clients']}<div hidden={view!=='download-clients'}><ProviderPanel mode="download-clients" active={view==='download-clients'} {providerVersion} relatedWrite={providerRelatedWrite} {tagVersions} onwrite={state=>downloadClientsWrite=state} onchange={()=>providerVersion++}/></div>{/if}
  {#if visited.providers}<div hidden={view!=='providers'}><ProviderPanel active={view==='providers'} request={healthSettingsRequest} onnavigate={(nonce,accepted)=>{if(nonce===healthSettingsRequest?.nonce)healthNavigation=accepted?'':'Requested settings navigation was declined or its readback failed. Return to Health to request it again.';}} relatedWrite={providerRelatedWrite} {tagVersions} {providerVersion} onwrite={state=>legacyProvidersWrite=state} oncdhwrite={state=>cdhWrite=state} onchange={()=>providerVersion++}/></div>{/if}
  {#if visited.activity}<div hidden={view!=='activity'||route.kind==='receipt'}><ActivityPanel active={view==='activity'&&route.kind!=='receipt'} relatedWrite={activityRelatedWrite} {providerVersion} onwrite={state=>activityWrite=state}/></div>{/if}
  {#if visited.health}<div hidden={view!=='health'}><HealthPanel active={view==='health'} onsettings={openHealthSettings}/></div>{/if}
  {#if view==='events'||view==='logs'||view==='update-logs'||view==='updates'}
    {#key view}<SystemDiagnostics {view} onrss={next=>rssDomain=next}/>{/key}
  {/if}
  {#if view==='status'}<SystemStatusPanel/>{/if}
  {#if view==='tasks'}<SystemTasks/>{/if}
  {#if view==='setup'}<SetupWizard onsaved={applyPreferences} onproviders={()=>providerVersion++} onclose={hash=>{transition(hash);}} />{/if}
  {#if view==='backup'}<BackupPanel/>{/if}
  {#if healthNavigation&&view==='providers'}<p role="status">{healthNavigation}</p>{/if}
  {#if view === 'blocklist'}<BlocklistPanel />{/if}
  {#if visited['custom-formats']}<div hidden={view !== 'custom-formats'}><CustomFormatPanel /></div>{/if}
  {#if visited.qualities}<div hidden={view !== 'qualities'}><QualityDefinitionsPanel relatedWrites={profileWrites} onwritestate={(scope,state) => {qualityWrites[scope]=state;}} onchange={(scope) => {qualityCatalogVersions[scope]++;}} /></div>{/if}
  {#if visited.profiles}<div hidden={view !== 'profiles'}><nav aria-label={tr("Profile sections")}><button aria-pressed={profileSection==='quality'} onclick={()=>profileSection='quality'}>{tr("Quality profiles")}</button><button aria-pressed={profileSection==='delay'} onclick={()=>{profileTabVisited.delay=true;profileSection='delay';}}>{tr("Delay profiles")}</button><button aria-pressed={profileSection==='release'} onclick={()=>{profileTabVisited.release=true;profileSection='release';}}>{tr("Release profiles")}</button></nav><div hidden={profileSection!=='quality'}><QualityProfilesPanel relatedWrites={qualityWrites} onwritestate={(scope,state) => {profileWrites[scope]=state;}} catalogVersions={qualityCatalogVersions} onchange={(scope) => {if(scope===domain) {void loadProfiles(); void load(page?.offset ?? 0);}}} /></div>{#if profileTabVisited.delay}<div hidden={profileSection!=='delay'}><DelayProfilesPanel request={delayRequest} tagVersions={tagVersions} relatedWrites={tagWrites} onwrite={(scope,state)=>delayWrites={...delayWrites,[scope]:state}} onchange={scope=>delayUsageVersion={...delayUsageVersion,[scope]:delayUsageVersion[scope]+1}} /></div>{/if}{#if profileTabVisited.release}<div hidden={profileSection!=='release'}><ReleaseProfilesPanel request={releaseRequest} tagVersions={tagVersions} relatedWrites={tagWrites} onwrite={(scope,state)=>releaseWrites={...releaseWrites,[scope]:state}} onchange={scope=>releaseUsageVersion={...releaseUsageVersion,[scope]:releaseUsageVersion[scope]+1}} /></div>{/if}</div>{/if}
  {#if visited['media-management']}<div hidden={view!=='media-management'}><h1>{tr("Media management")}</h1><RootFoldersPanel /><RevisionPolicyPanel /><ImportPolicyPanel /><RecycleBinPanel /></div>{/if}
  {#if visited.history}<div hidden={view!=='history'}><HistoryPanel /></div>{/if}
  {#if visited.general}<div hidden={view!=='general'}><GeneralSettingsPanel showKeys={view === 'general' && !!account} {account} /></div>{/if}
  {#if view === 'naming'}<NamingPanel />{/if}
  {#if visited['import-existing']}<div hidden={view !== 'import-existing'}><ImportExistingLibraryPanel bind:this={importPanel} initial={route.kind==='import-root' ? route : null} onroute={transition} preferredProfiles={{tv:preferences?.tv.quality_profile_id,movies:preferences?.movies.quality_profile_id}} /></div>{/if}
  {#if visited['import-lists']}<div hidden={view!=='import-lists'}><h1>{tr("Import lists")}</h1><ImportListsPanel /></div>{/if}
  {#if visited.metadata}<div hidden={view!=='metadata'}><MetadataOptionsPanel initialSettings={currentUiSettings} onapply={applyPreferences} /><MetadataConsumers /></div>{/if}
  {#if visited.notifications}<div hidden={view!=='notifications'}><h1>{tr("Connect")}</h1><NotificationsPanel {tagVersions} /></div>{/if}
  {#if visited.tags}<div hidden={view!=='tags'}><TagsPanel relatedWrites={tagRelatedWithProviders} usageVersions={profileUsageVersion} ondelay={openDelay} onrelease={openRelease} onautotag={openAutoTag} oncollection={openCollection} onwrite={(scope,state)=>tagWrites={...tagWrites,[scope]:state}} onchange={scope=>tagVersions={...tagVersions,[scope]:tagVersions[scope]+1}} onowner={(scope,id)=>transition(libraryHash(scope,id))} /></div>{/if}
  <div hidden={view !== 'library'}>
  {#if !adding}<h1>{tr(title)}</h1>{/if}
  {#if refreshProgress}<p role="status">{refreshProgress}</p>{/if}
  {#if refreshError}<p role="alert">{refreshError}</p>{/if}
  {#if refreshingTitles}<button disabled={stopRefresh} onclick={()=>stopRefresh=true}>{tr("Stop after current title")}</button>{/if}
  {#if !preferences}<p role="note">{tr("Library preferences unavailable. Using defaults.")} <a href={hashFor('ui')}>{tr("Reload UI settings")}</a></p>{/if}
  {#if route.kind==='detail' || route.kind==='detail-slug'}<a class="back-to-list" href={libraryHash(domain)}>{tr("Back to")} {domain==='tv'?'series':'movies'} {tr("list")}</a>{/if}
  <div class="toolbar"><nav aria-label={tr("Library type")}><button disabled={libraryLocked} aria-pressed={domain === 'tv'} onclick={() => transition(libraryHash('tv'))}>{tr("TV")}</button><button disabled={libraryLocked} aria-pressed={domain === 'movies'} onclick={() => transition(libraryHash('movies'))}>{tr("Movies")}</button></nav><button class="primary" disabled={libraryLocked} onclick={() => transition(adding ? libraryHash(domain) : `#/add/${domain}`)}>{adding ? tr('Close add form') : domain === 'tv' ? tr('Add series') : tr('Add movie')}</button></div>
  {#if error}<p role="alert" class="error">{tr(error)}</p>{/if}{#if notice}<p role="status">{tr(notice)}</p>{/if}{#if saving}<p role="status">{tr("Saving library changes…")}</p>{/if}
  {#if bulkError}<p class="error" role="alert">{bulkError}</p>{/if}
  {#if adding}
    <section class="add-section" aria-labelledby="add-heading"><h1 id="add-heading">{domain === 'tv' ? tr('Add series') : tr('Add movie')}</h1>
      <form onsubmit={(event) => {event.preventDefault(); void search();}}><label>{tr("Search catalogue")}<input bind:value={term} required maxlength="256" placeholder={domain === 'tv' ? tr('Title or tvdb:123') : tr('Title, tmdb:123 or imdb:tt1234567')} /></label><button disabled={searching||libraryLocked}>{tr("Search")}</button></form>
      {#if searching}<p role="status">{tr("Searching catalogue…")}</p>{:else if searched && !results.length}<p>{tr("No matches. Try a different title or catalogue ID.")}</p>{/if}
      {#if choice}<button type="button" disabled={libraryLocked} onclick={backToResults}>{memberPolicy ? tr('Back to collection') : tr('Back to results')}</button>
      {:else}<LookupResults {results} disabled={libraryLocked} onchoose={choose} />{/if}
      {#if choice}
        <form onsubmit={(event) => {event.preventDefault(); void add();}}>
          <h2 class="choice-heading" bind:this={choiceHeading} tabindex="-1">{choice.title}</h2>
          {#if choice.library_id !== null}<p role="note">{tr("This title is already in your library.")} <a href={libraryHash(choice.media_type,choice.library_id)}>{tr("Open")} {choice.title}</a></p>{/if}
          {#key choice}
            <LibraryDestination {domain} disabled={saving||creationUncertain}
              title={choice.title} year={choice.year} externalId={choice.external_id} collectionRoot={memberPolicy?.root_folder_id} memberAdd={!!memberPolicy}
              preferredRoot={preferences?.[domain].root_folder_id} preferredProfile={memberPolicy?.quality_profile_id ?? preferences?.[domain].quality_profile_id}
              bind:path bind:rootId bind:profileId={newProfileId} bind:monitored={newMonitored}
              bind:createFolder bind:openSearch bind:rootLocked bind:options />
            {#if domain==='tv'}
              <label>Episode order<select bind:value={newEpisodeOrder} disabled={libraryLocked}><option value="aired">{tr("Aired")}</option><option value="dvd">DVD</option></select></label>
              <p>{tr("DVD order requires complete DVD numbering from the metadata source.")}</p>
              <EpisodePreset bind:value={newPreset} adding disabled={libraryLocked} />
              <AddSeasonPicker tvdbId={choice.external_id} disabled={libraryLocked} presetActive={newPreset !== ''} bind:seasons={newSeasons} oncustomize={()=>{newPreset='';}} />
            {:else}
              <label>{tr("Minimum availability")}<select bind:value={newAvailability} disabled={libraryLocked}>
                {#each AVAILABILITIES as option}<option value={option.value}>{option.label}</option>{/each}
              </select></label>
            {/if}
            {#if memberPolicy}
              <p>{tr("Adding only this movie leaves monitoring for")} {memberPolicy.title} {tr("unchanged.")}</p>
              <label><input type="checkbox" checked={memberSearch && newMonitored} disabled={libraryLocked || !newMonitored} onchange={e=>memberSearch=e.currentTarget.checked} />{tr("Search on add (may download automatically)")}</label>
            {/if}
            <CreateTags initialIds={memberPolicy?.tag_ids} {domain} catalogVersion={tagVersions[domain]} disabled={libraryLocked||tagWrites[domain]!=='idle'} onchange={(ids,ready)=>{creationIds=ids;creationReady=ready;}} />
          {/key}
          <button class="primary" disabled={libraryLocked||!creationReady||tagWrites[domain]!=='idle'}>{tr("Add to library")}</button>
          {#if conflictingItem}<a href={libraryHash(conflictingItem.media_type,conflictingItem.id)}>{tr("Open existing")} {conflictingItem.title}{#if conflictingItem.media_type !== domain}{' '}({conflictingItem.media_type === 'tv' ? tr('TV') : tr('Movies')}){/if}</a>{/if}
        </form>
      {/if}
    {#if creationUncertain}<p role="alert">{tr("Add outcome unknown. Check for the created item before retrying.")}</p><button disabled={saving || manualWrite!=='idle' || fileWrite!=='idle' || assignmentWrites[domain]!=='idle'} onclick={reconcileCreation}>{tr("Check creation outcome")}</button>{/if}
    </section>
  {/if}
  {#key domain}
    <LibraryRemoval bind:this={removal} {domain} locked={libraryLocked || fileDirty || settingsDirty || seasonDirty || detailLoading}
      onwrite={busy=>{removing=busy;if(busy)++importReadEpoch;}} onremoved={removed}/>
    <LibraryMoves bind:this={moveEditor} {domain} active={view==='library'}
      locked={libraryLocked || fileDirty || settingsDirty || detailLoading}
      onwrite={writing=>{moveWriting=writing;if(writing)++importReadEpoch;}} oncomplete={refreshAfterScan} />
  {/key}
  <details bind:open={tagsOpen}><summary>{tr("Edit library tags")}</summary>
  {#if tagsOpen || assignmentWrites[domain]!=='idle'}
  <LibraryTagsPanel bind:this={tagEditor} {domain} items={page?.items??[]} {selected} catalogVersion={tagVersions[domain]} relatedWrite={manualWrite!=='idle'?manualWrite:fileWrite!=='idle'?fileWrite:tagWrites[domain]!=='idle'?tagWrites[domain]:saving?'busy':creationUncertain?'uncertain':'idle'} onwrite={(scope,state)=>{if(state!=='idle')++importReadEpoch;assignmentWrites={...assignmentWrites,[scope]:state};}} onsaved={tagsSaved} />
  {/if}</details>
  {#snippet releaseSearch()}
    {#if searchTarget && view === 'library'}{#key `${searchTarget.media_type}:${searchTarget.id}`}<ReleaseSearchPanel target={searchTarget} label={searchLabel} initialSearch="interactive" onsettings={openDelay} />{/key}{/if}
  {/snippet}
  {#snippet metadataRefresh(item:LibraryItem)}
    {#if view === 'library'}{#key `${item.media_type}:${item.id}`}<MetadataRefreshPanel collectionPending={item.collection_metadata_pending} target={item.media_type === 'tv' ? {media_type:'tv',series_id:item.id} : {media_type:'movies',movie_id:item.id}} onreload={() => {if(selected) {void load(page?.offset ?? 0); void select(selected.id);}}} />{/key}{/if}
  {/snippet}
  {#snippet mediaFilesContent()}
    {#if fileTarget}
      <MediaFilesPanel
        bind:this={filePanel}
        target={fileTarget}
        active={view==='library' && !detailLoading && !!selected && selected.id===fileTarget.id && domain===fileTarget.domain && (domain==='tv' ? detailTab==='overview' : movieTab==='files')}
        relatedWrite={fileRelatedWrite}
        discardVersion={fileDiscardVersion}
        refreshVersion={fileRefresh.domain===fileTarget.domain && fileRefresh.id===fileTarget.id?fileRefresh.version:0}
        onwrite={state=>{if(state!=='idle')++importReadEpoch;fileWrite=state;}}
        ondirty={dirty=>fileDirty=dirty}
        onsaved={filesSaved}
        ondeleted={filesDeleted}
      />
    {/if}
  {/snippet}
  <div class="workspace" class:overview={!selectionOwner}>
    <article aria-label={tr("Library detail")} hidden={!selectionOwner}>
      {#if detailLoading}<p role="status">{tr("Loading details…")}</p>{/if}
        {#if view === 'library' && fileTarget && fileTarget.domain === selectionOwner?.domain && fileTarget.id === selectionOwner.id}{#key `${fileTarget.domain}:${fileTarget.id}`}<FolderScan domain={fileTarget.domain} id={fileTarget.id} consumeStart={consumeAddedScan}
          disabled={!selected || detailLoading || libraryLocked || fileDirty} oncomplete={command=>{refreshAfterScan({domain:command.media_type,owners:[(command.series_id??command.movie_id)!]});}} />{/key}
      {/if}
      {#if selected && !detailLoading}
        {#if domain === 'movies'}
          <TitleDetailHeader
            item={selected}
            poster={selected.poster ?? movieFacts?.poster ?? null}
            fanart={selected.fanart ?? movieFacts?.fanart ?? null}
            originalTitle={movieFacts?.original_title ?? null}
            links={movieExternalLinks(selected)}
          >
            {#snippet statusSlot()}
              <MovieFileStatus movieId={selected!.id} count={selected!.statistics.file_count} refreshVersion={filePollVersion+(movieFileVersion.id===selected!.id?movieFileVersion.version:0)} />
            {/snippet}
            {#snippet toolbar()}
              <button type="button" class="primary" onclick={() => startMovieSearch('automatic')}>{tr("Search Movie")}</button>
              <button type="button" onclick={() => startMovieSearch('interactive')}>{tr("Search movie releases")}</button>
              {#if selected!.statistics.file_count === 0}<button type="button" disabled={manualWrite!=='idle'} onclick={()=>openImport(null)}>{tr("Import movie")}</button>{:else}<button type="button" disabled={manualWrite!=='idle'} onclick={()=>openImport(null)}>{tr("Replace movie file")}</button>{/if}
              <button type="button" disabled={manualWrite!=='idle'} onclick={() => selected && openInteractiveImport({ domain: 'movies', id: selected.id, title: selected.translated_title ?? selected.title, path: selected.path }, `${tr('Manage Files')} · ${selected.translated_title ?? selected.title}`)}>{tr("Manage Files")}</button>
              <button type="button" disabled={libraryLocked||settingsDirty} onclick={() => patch({monitored: !selected!.monitored})}>{selected!.monitored ? tr('Unmonitor') : tr('Monitor')} movie</button>
              <button type="button" disabled={libraryLocked || fileDirty || settingsDirty || seasonDirty} onclick={()=>selected && moveEditor?.choose([selected])}>{tr("Move folder")}</button>
              <button type="button" disabled={libraryLocked || fileDirty || settingsDirty || seasonDirty} onclick={()=>selected && removal?.choose([selected])}>{tr("Remove from library")}</button>
            {/snippet}
          </TitleDetailHeader>
          {#if selected.monitored && selected.settings.quality_profile_id === null}<p role="note">{tr("No quality profile is assigned, so every release for this title is rejected. Choose one under")} <strong>{tr("Library settings")}</strong>.</p>{/if}
          {#if view === 'library'}{#key `movies:${selected.id}:${(selected.tag_ids ?? []).join(',')}:${tagVersions.movies}`}<MovieFactsPanel movieId={selected.id} {clock} runtimeFormat={preferences?.movies.display?.movie_runtime_format ?? 'hours_minutes'} oncollection={openCollection} onfacts={loaded => { if (selected?.media_type === 'movies' && (!loaded || loaded.movie_id === selected.id)) movieFacts = loaded; }} />{/key}{/if}
          <details><summary>{tr("Library settings")}</summary><form onchange={()=>settingsDirty=true} onsubmit={(event) => {event.preventDefault(); saveSettings();}}>
            <fieldset disabled={saving||seasonDirty}>
            <label>{tr("Minimum availability")}<select aria-label={tr("Minimum availability")} bind:value={availability}><option value="">{tr("Unknown")}</option>{#each AVAILABILITIES as option}<option value={option.value}>{option.label}</option>{/each}</select></label><p>{tr("Background release decisions use this policy and the known release dates.")}</p>
            <label>{tr("Quality profile")}<select aria-label={tr("Quality profile")} bind:value={profileId} disabled={profilesLoading}>
              <option value={null}>{tr("Unassigned")}</option>
              {#if profileId !== null && !profiles?.items.some(item => item.id === profileId)}<option value={profileId}>{profileId === selected.settings.quality_profile_id ? selected.settings.profile_name ?? `Profile ${profileId}` : `Profile ${profileId}`}</option>{/if}
              {#each profiles?.items ?? [] as profile (profile.id)}<option value={profile.id}>{profile.name}</option>{/each}
            </select></label>
            {#if profilesLoading}<p role="status">{tr("Loading quality profiles…")}</p>{/if}
            {#if profilesError}<p role="alert" class="error">{profilesError}</p><button type="button" onclick={() => loadProfiles()}>{tr("Retry quality profiles")}</button>{/if}
            {#if profiles}<div class="actions"><button type="button" disabled={profilesLoading || profiles.offset === 0} onclick={() => loadProfiles(Math.max(0, profiles!.offset - 50))}>{tr("Previous profiles")}</button><button type="button" disabled={profilesLoading || profiles.offset + profiles.limit >= profiles.total} onclick={() => loadProfiles(profiles!.offset + profiles!.limit)}>{tr("Next profiles")}</button></div>{/if}
            <button aria-keyshortcuts="Control+s Meta+s" disabled={libraryLocked || profilesLoading}>{tr("Save settings")}</button>
            </fieldset></form></details>
          {#if fileWrite==='idle'}
            {#key `${selected.id}:${movieFileVersion.id===selected.id?movieFileVersion.version:0}`}<MovieRenamePreviewPanel movieId={selected.id} onrenamed={() => void renamed()} />{/key}
          {:else}<p role="status">{tr("Filename previews are available after the file metadata write is reconciled.")}</p>{/if}
          {@render metadataRefresh(selected)}
        {:else}
          <section aria-label={tr("Series details")}>
            <TitleDetailHeader
              item={selected}
              alternateTitles={selected.series_facts?.alternate_titles ?? []}
              links={seriesExternalLinks(selected)}
            >
              {#snippet toolbar()}
                <button type="button" class="primary" disabled={manualWrite!=='idle'} onclick={() => selected && openInteractiveImport({ domain: 'tv', id: selected.id, title: selected.translated_title ?? selected.title, path: selected.path }, `${tr('Manage Episodes')} · ${selected.translated_title ?? selected.title}`)}>{tr("Manage Episodes")}</button>
                <button type="button" disabled={libraryLocked||settingsDirty} onclick={() => patch({monitored: !selected!.monitored})}>{selected!.monitored ? tr('Unmonitor') : tr('Monitor')} series</button>
                <button type="button" disabled={libraryLocked || fileDirty || settingsDirty || seasonDirty} onclick={()=>selected && moveEditor?.choose([selected])}>{tr("Move folder")}</button>
                <button type="button" disabled={libraryLocked || fileDirty || settingsDirty || seasonDirty} onclick={()=>selected && removal?.choose([selected])}>{tr("Remove from library")}</button>
              {/snippet}
            </TitleDetailHeader>
            {#if selected.series_facts}
              {@const facts = selected.series_facts}
              {@const next = episodeAirDate(facts.next_airing, null, clock)}
              {#if facts.overview}<p>{facts.overview}</p>{/if}
              <dl class="series-facts">
                {#if facts.status}<dt>{tr("Status")}</dt><dd>{facts.status}</dd>{/if}
                {#if facts.network}<dt>Network</dt><dd>{facts.network}</dd>{/if}
                {#if selected.runtime}<dt>{tr("Runtime")}</dt><dd>{selected.runtime} {tr("min")}</dd>{/if}
                {#if facts.genres.length}<dt>{tr("Genres")}</dt><dd>{facts.genres.join(', ')}</dd>{/if}
                {#if facts.first_aired && parseLocalDate(facts.first_aired)}<dt>{tr("First aired")}</dt><dd>{clock?.label(facts.first_aired) ?? facts.first_aired}</dd>{/if}
                {#if next}<dt>{tr("Next airing")}</dt><dd>{next.label}</dd>{/if}
              </dl>
            {/if}
          </section>
          <div class="detail-tabs" role="tablist" aria-label={tr("Title views")}>
            <button type="button" role="tab" id="series-tab-overview" aria-controls="series-panel-overview" aria-selected={detailTab === 'overview'} onclick={() => { detailTab = 'overview'; }}>{tr("Overview")}</button>
            <button type="button" role="tab" id="series-tab-history" aria-controls="series-panel-history" aria-selected={detailTab === 'history'} onclick={() => { detailTab = 'history'; }}>{tr("History")}</button>
          </div>
          <div id="series-panel-history" role="tabpanel" aria-labelledby="series-tab-history" hidden={detailTab !== 'history'}>
            {#if detailTab === 'history'}
              {#key `tv:${selected.id}`}
                <TitleHistoryTab domain="tv" id={selected.id} title={selected.translated_title ?? selected.title} />
              {/key}
            {/if}
          </div>
          <div id="series-panel-overview" role="tabpanel" aria-labelledby="series-tab-overview" hidden={detailTab !== 'overview'}>
            {#if detailTab === 'overview'}
              {#if selected.monitored && selected.settings.quality_profile_id === null}<p role="note">{tr("No quality profile is assigned, so every release for this title is rejected. Choose one under")} <strong>{tr("Library settings")}</strong>.</p>{/if}
              {@render metadataRefresh(selected)}
              <details><summary>{tr("Library settings")}</summary><form onchange={()=>settingsDirty=true} onsubmit={(event) => {event.preventDefault(); saveSettings();}}>
                <fieldset disabled={saving||seasonDirty}>
                <label>{tr("Series type")}<select aria-label={tr("Series type")} bind:value={seriesType}><option value="">{tr("Unknown")}</option><option value="standard">{tr("Standard")}</option><option value="daily">{tr("Daily")}</option><option value="anime">Anime</option></select></label><label>{tr("Season folders")}<select aria-label={tr("Season folders")} aria-describedby="series-season-help" bind:value={seasonFolder}><option value="">{tr("Unknown")}</option><option value="true">{tr("Enabled")}</option><option value="false">{tr("Disabled")}</option></select></label>
                <label>Episode order<select bind:value={episodeOrder}><option value="aired">{tr("Aired")}</option><option value="dvd" disabled={!selected.settings.dvd_available}>DVD</option></select></label>
                {#if !selected.settings.dvd_available}<p>{tr("Refresh metadata to check for DVD numbering.")}</p>{/if}
                <small id="series-season-help">{tr("Automatic imports and Rename place episodes in season and specials folders when a")} <a href="#/settings/naming">{tr("folder format")}</a> {tr("is set.")}</small>
                <label>{tr("Scene numbering")}<select aria-label={tr("Scene numbering")} bind:value={sceneNumbering}><option value="">{tr("Unknown")}</option><option value="true">{tr("Enabled")}</option><option value="false">{tr("Disabled")}</option></select></label><label>{tr("Monitor new seasons")}<select aria-label={tr("Monitor new seasons")} bind:value={newItems}><option value="">{tr("Unknown")}</option><option value="all">{tr("All")}</option><option value="none">{tr("None")}</option></select></label>
                <label>{tr("Quality profile")}<select aria-label={tr("Quality profile")} bind:value={profileId} disabled={profilesLoading}>
                  <option value={null}>{tr("Unassigned")}</option>
                  {#if profileId !== null && !profiles?.items.some(item => item.id === profileId)}<option value={profileId}>{profileId === selected.settings.quality_profile_id ? selected.settings.profile_name ?? `Profile ${profileId}` : `Profile ${profileId}`}</option>{/if}
                  {#each profiles?.items ?? [] as profile (profile.id)}<option value={profile.id}>{profile.name}</option>{/each}
                </select></label>
                {#if profilesLoading}<p role="status">{tr("Loading quality profiles…")}</p>{/if}
                {#if profilesError}<p role="alert" class="error">{profilesError}</p><button type="button" onclick={() => loadProfiles()}>{tr("Retry quality profiles")}</button>{/if}
                {#if profiles}<div class="actions"><button type="button" disabled={profilesLoading || profiles.offset === 0} onclick={() => loadProfiles(Math.max(0, profiles!.offset - 50))}>{tr("Previous profiles")}</button><button type="button" disabled={profilesLoading || profiles.offset + profiles.limit >= profiles.total} onclick={() => loadProfiles(profiles!.offset + profiles!.limit)}>{tr("Next profiles")}</button></div>{/if}
                <button aria-keyshortcuts="Control+s Meta+s" disabled={libraryLocked || profilesLoading}>{tr("Save settings")}</button>
                </fieldset></form></details>
              {#key `tv:${selected.id}`}<SeriesRenamePanel seriesId={selected.id} onrenamed={() => void renamed()} />{/key}
              <SeasonEditor bind:choices={seasonChoices} seasons={selected.seasons??[]} disabled={libraryLocked||settingsDirty} save={seasons=>patch({seasons})}/>
              {#if view === 'library'}
                {#key selected.id}
                  <TvSearchGroups
                    bind:this={tvSearchGroups}
                    seriesId={selected.id}
                    monitored={selected.monitored}
                    seasons={selected.seasons??[]}
                    disabled={libraryLocked||settingsDirty||fileDirty||seasonDirty}
                    onsettings={openDelay}
                    onstate={next => { tvSearchGroupState = next; }}
                  />
                {/key}
              {/if}
              {#if currentEpisode && view==='library'}
                <EpisodeDialog episode={currentEpisode} series={selected.title} initialSearch={episodeDialog?.mode} onclose={()=>episodeDialog=null} onsettings={openDelay} />
              {/if}
              <SeriesSeasonAccordions
                series={selected}
                {episodes}
                {episodeTotal}
                {episodeDescending}
                bind:selectedEpisodes
                selectedImportEpisodeId={episodeId}
                {clock}
                {libraryLocked}
                {settingsDirty}
                {fileDirty}
                {seasonDirty}
                {detailLoading}
                manualWriteBusy={manualWrite!=='idle'}
                searchGroupState={tvSearchGroupState}
                onToggleDescending={() => { void select(selected!.id, !episodeDescending); }}
                onToggleSeasonMonitor={(seasonNumber, monitored) => { void patch({ seasons: [{ number: seasonNumber, monitored }] }); }}
                onAutoSearchSeason={seasonNumber => { tvSearchGroups?.startSeasonSearch(seasonNumber); }}
                onLoadMoreSeason={loadMoreSeasonEpisodes}
                onMonitorEpisode={monitor}
                onMonitorSelectedEpisodes={monitorSelectedEpisodes}
                onOpenEpisodeDialog={(id, mode) => { searchTarget = null; episodeDialog = mode ? { id, mode } : { id }; }}
                onOpenEpisodeSearch={id => { searchTarget = { media_type: 'episode', id }; }}
                onOpenEpisodeImport={id => { void openImport(id); }}
                onOpenDelaySettings={openDelay}
              />
              {@render releaseSearch()}
            {/if}
          </div>
        {/if}
      {:else if !detailLoading}<div class="empty">{#if route.kind==='detail' || route.kind==='detail-slug'}<h2>{tr("Title unavailable")}</h2><a href={libraryHash(domain)}>{tr("Return to Library")}</a>{:else}<h2>{tr("Select a title")}</h2><p>{tr("Review monitoring, inspect episodes and import an existing media file.")}</p>{/if}</div>{/if}
      {#if fileTarget && fileTarget.domain === 'movies'}
        <div hidden={view!=='library' || detailLoading || !selected || selected.id!==fileTarget.id || domain!=='movies'}>
          <MovieDetailTabs
            movie={selected && selected.media_type === 'movies' ? selected : null}
            bind:activeTab={movieTab}
            searchRequest={movieSearchRequest}
            extraRefreshVersion={filePollVersion+(movieFileVersion.id===fileTarget.id?movieFileVersion.version:0)+(fileRefresh.domain==='movies'&&fileRefresh.id===fileTarget.id?fileRefresh.version:0)}
            onOpenDelaySettings={openDelay}
            filesPanel={mediaFilesContent}
          />
        </div>
      {:else if fileTarget}
        <div hidden={view!=='library' || detailTab!=='overview' || detailLoading || !selected || selected.id!==fileTarget.id || domain!=='tv'}>
          {@render mediaFilesContent()}
        </div>
      {/if}
    </article>
    {#key domain}
      <LibraryList {domain} columns={display?.columns} serverPageSize={preferences?.[domain].limit ?? 25} viewOptions={activeViewOptions} onviewoptions={updateViewOptions} {page} {preset} onpreset={applyPreset} {loading} locked={libraryLocked} ontags={editSelectionTags} onmove={moveSelection} onremove={items=>removal?.choose(items)} presetLocked={fileDirty||settingsDirty||seasonDirty||detailLoading||profileWrites[domain]!=='idle'} selected={selected?.id}
        onmanualimport={() => openInteractiveImport(null, domain === 'tv' ? tr('Manual Import · TV') : tr('Manual Import · Movies'))}
        {bulkProgress} onstopbulk={() => { bulkStopRequested = true; }}
        onfilewrite={busy=>{selectionFileWriting=busy;if(busy)++importReadEpoch;}} onfileschanged={refreshAfterScan}
        {savedFilter} onfilter={applySavedFilter} bind:query={filter} bind:sort bind:descending bind:layout filters={preferences?.[domain].filters ?? []} onload={load} onmonitor={monitorTitles} onrefresh={refreshTitles} {refreshingTitles} />
    {/key}
  </div>
  </div>
  <div hidden={view!=='library'}>
    {#if pollError}<p role="status">{tr("Library data may be out of date. Retrying automatically.")} {pollError}</p>{/if}
    {#if importRefreshError}<p role="alert">{tr("Library changes were saved, but the refresh failed:")} {importRefreshError}</p><button disabled={libraryLocked || importRefreshing} onclick={()=>importRefreshError=''}>{tr("Retry library refresh")}</button>{/if}
    <details bind:open={manualOpen}><summary>{tr("Manual import")}</summary>
    <ImportPanel bind:this={importEditor} onrestore={()=>manualOpen=true} {target} label={targetLabel} owner={selected?{domain,id:selected.id}:null} episodes={domain==='tv'?episodes:[]} {targetHasFile} active={view==='library'&&manualOpen} relatedWrite={manualRelatedWrite} onwrite={state=>{if(state!=='idle')++importReadEpoch;manualWrite=state;}} oncomplete={refreshAfterImport} />
    </details>
    <details bind:open={scanOpen}><summary bind:this={scanSection}>{tr("Downloaded scan")}</summary>
    <DownloadedScanPanel {domain} active={view==='library'&&scanOpen} request={scanRequest} relatedWrite={scanRelatedWrite} onwrite={state=>{if(state!=='idle')++importReadEpoch;scanWrite=state;}} oncomplete={refreshAfterScan} />
    </details>
  </div>
  {#if interactiveImport && view === 'library'}
    <InteractiveImportModal
      domain={interactiveImport.domain}
      allowDomainSwitch={false}
      initialOwner={interactiveImport.owner ?? null}
      title={interactiveImport.title ?? ''}
      onclose={() => { interactiveImport = null; }}
      oncomplete={({ domain: d }) => {
        refreshAfterScan({ domain: d, owners: selected && selected.media_type === d ? [selected.id] : null });
      }}
    />
  {/if}
</main>
</div>

<style>
  .series-facts{display:grid;grid-template-columns:auto minmax(0,1fr);gap:.3rem 1rem;overflow-wrap:anywhere}
  .series-facts dd{margin:0}
  .detail-tabs{display:flex;gap:.5rem;margin:.75rem 0 1rem;border-bottom:1px solid #cbd5de;padding-bottom:.5rem}
  .detail-tabs button[aria-selected=true]{background:#e0ebfb;border-color:#245ba8;color:#173f79;font-weight:650}

  :global(*){box-sizing:border-box} :global(body){margin:0;background:#f3f6f8;color:#243746;font:15px/1.5 Inter,"Segoe UI",sans-serif} :global(button),:global(input),:global(select){font:inherit} :global(button){border:1px solid #98a9b8;border-radius:5px;padding:.5rem .8rem;background:#fff;color:#243746;cursor:pointer} :global(button:hover:not(:disabled)){background:#e7eef7} :global(button:disabled){opacity:.55;cursor:default} :global(button[aria-pressed=true]),:global(button[aria-current=true]){background:#e0ebfb;border-color:#245ba8;color:#173f79} :global(:focus-visible){outline:3px solid #245ba8;outline-offset:3px} :global(.primary){background:#245ba8;color:#fff;border-color:#245ba8} :global(.primary:hover:not(:disabled)){background:#194a8e} :global(h1){font-size:1.65rem;line-height:1.2;margin:0 0 1rem} :global(h2){font-size:1.15rem;margin:1.5rem 0 .6rem} :global(h3){font-size:1rem} :global(p){max-width:76ch} :global(.error){color:#a12637;background:#fff0f2;padding:.8rem;border-left:3px solid #a12637} :global(.muted), :global(.path){overflow-wrap:anywhere} :global(form){display:grid;gap:.8rem;max-width:620px;margin:1rem 0} :global(label){display:grid;gap:.3rem;font-weight:600} :global(input),:global(select){width:100%;padding:.6rem;border:1px solid #8e9faa;border-radius:4px;background:#fff;color:#243746} :global(form button){justify-self:start} :global(.actions){display:flex;flex-wrap:wrap;gap:.6rem} :global(.import-panel){background:#fff;border-top:3px solid #245ba8;padding:1.5rem;margin-top:1.5rem} :global(.import-panel h2){margin-top:0} :global(dl){display:grid;grid-template-columns:130px 1fr;gap:.4rem} :global(dt){font-weight:600} :global(dd){margin:0;overflow-wrap:anywhere}
  fieldset{display:contents}
  .workspace.overview{grid-template-columns:minmax(0,1fr)}
  .back-to-list{display:inline-block;margin-bottom:1rem;color:var(--link, #164f95)}
  @media(min-width:801px){.workspace>article{grid-area:1/2}.back-to-list{display:none}}
  main>div>details{border:1px solid #cbd5de;background:#fff;padding:.8rem 1rem;margin:.85rem 0}
  .shell{display:grid;grid-template-columns:13rem minmax(0,1fr);min-height:calc(100dvh - 4rem)}
  .shell main{margin:0 auto;width:100%;min-width:0;overflow-wrap:anywhere}
  .skip{position:absolute;left:1rem;top:-8rem;background:#fff;padding:.75rem;z-index:10}
  .skip:focus{top:1rem}
  :global(#app :is(input[type="checkbox"],input[type="radio"],summary)){min-width:24px;min-height:24px}
  .shell :global(input[type="checkbox"]),.shell :global(input[type="radio"]){width:1.1rem;height:1.1rem;flex-shrink:0;padding:0;margin:.15rem;accent-color:#245ba8}
  .shell :global(label:has(>input[type="checkbox"])),.shell :global(label:has(>input[type="radio"])){display:flex;gap:.45rem;align-items:center}
  .shell :global(input),.shell :global(select),.shell :global(textarea){max-width:100%;min-width:0}
  .shell :global(h1){width:fit-content;max-width:100%}
  .shell :global(h1:focus){outline-offset:4px}
  dialog{width:min(32rem,90vw);border:1px solid #cbd5de;border-radius:.5rem;color:inherit}
  dialog::backdrop{background:#10233588}
  .toolbar,nav,.masthead{flex-wrap:wrap}
  .account{display:flex;align-items:center;gap:.8rem;margin-left:auto;min-width:0}
  .account span{overflow-wrap:anywhere}
  .account button{white-space:nowrap}
  @media(max-width:800px){.shell{grid-template-columns:minmax(0,1fr);grid-template-rows:auto 1fr}}
  .choice-heading{scroll-margin-top:1rem}
  .masthead{padding:1rem max(1.25rem,calc((100vw - 1360px)/2));display:flex;align-items:center;gap:1.5rem;background:#243746;color:white}.masthead[data-header-color="blue"]{background:#163d73}.masthead[data-header-color="slate"]{background:#1e293b}.masthead[data-header-color="purple"]{background:#3b1f6e}.masthead[data-header-color="green"]{background:#14492d}.masthead[data-header-color="amber"]{background:#6b340a}.masthead[data-header-color="red"]{background:#6e1824}.brand{font-size:1.5rem;letter-spacing:-.06em;font-weight:800;color:inherit;text-decoration:none}main{max-width:1400px;padding:1.5rem}.toolbar{display:flex;justify-content:space-between;gap:1rem;margin-bottom:1.5rem}nav{display:flex;gap:.5rem}.workspace{display:grid;grid-template-columns:minmax(260px,330px) minmax(0,1fr);background:#fff;border:1px solid #cbd5de}article{padding:1.5rem;min-width:0}.empty{padding:2rem 0}.add-section{background:#fff;padding:1.5rem;border-left:4px solid #245ba8;margin-bottom:1.5rem}details{margin:1.5rem 0}summary{cursor:pointer;font-weight:600}
  @media(max-width:380px){.masthead > span{display:none}.masthead{gap:.5rem}}
  @media(max-width:800px){.workspace{grid-template-columns:1fr}main{padding:1rem}article{padding:1rem}.masthead{padding:1rem}.toolbar{align-items:center}:global(dl){grid-template-columns:1fr}:global(dd){margin-bottom:.5rem}}
</style>
