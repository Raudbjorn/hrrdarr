<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import PathPicker from './PathPicker.svelte';
  import { useTranslation } from './i18n';
  import { formatSeconds } from './instant';
  import { onMount } from 'svelte';
  import RemotePathMappings from './RemotePathMappings.svelte';
  import IndexerOptionsPanel from './IndexerOptionsPanel.svelte';
  import CompletedDownloadHandlingPanel from '../features/settings/CompletedDownloadHandlingPanel.svelte';
  import DownloadHandlingSettings from './DownloadHandlingSettings.svelte';
  import DownloadFailures from './DownloadFailures.svelte';
  import ClientBatchActions from './ClientBatchActions.svelte';
  import ClientGuidance from './ClientGuidance.svelte';
  import {labelDraft,labelScope,qbitDraft,torrentScopeConflict} from './provider-draft';
  import TrackerScopeFields from './TrackerScopeFields.svelte';
  import TrackerSecretFields from './TrackerSecretFields.svelte';
  import type { ApiPage, MediaDomain, Tag, TrackerScope, DownloadScope, Provider, ProviderDraftResult, ProviderImplementation, ProviderInput, ProviderSettings, ProviderTemplate, ProviderTestResult, NzbgetPriority, NzbgetScope, TorrentPlacement, TorrentQueuePriority, TransmissionScope, UsenetPriority, UsenetScope } from './api.generated';
  import {backoffSummary,clientBinding,moveWarning,eligibleDownloadClient,feedScope,FEED_INFO,indexerOptions,indexerScope,isClientImplementation,isDownloadClient,isIndexer,isIndexerImplementation,isTrackerImplementation,matchesPendingProvider,mergeProviderPages,MOVIE_FLAGS,protocolOf,reportsFailures,requiresCredentials,scopeSummary,trackerCredentials,trackerDraft,trackerScope,TRACKERS,type TrackerDraft,type TrackerImplementation,type TrackerSecrets,parseTransmissionEndpoint,transmissionEndpoint,transmissionPlacementConflict,transmissionPlacementProblem,transmissionRpcUrl,TRANSMISSION_DEFAULT_PORT,TRANSMISSION_DEFAULT_URL_BASE,type PendingProvider} from './provider-draft';
  import type {SettingsWriteState} from './api';
  import {getHealth, listTags, readDownloadHandling, listProviders, getProvider, getProviderSchema, createProvider, updateProvider, deleteProvider, waitingDownloads, testProvider, testProviderDraft} from './api';
  import {hashFor} from './routes';

  const tr = useTranslation();
  let {mode='all',active=true,relatedWrite='idle',tagVersions={tv:0,movies:0},providerVersion=0,request=null,onnavigate=()=>{},onwrite=()=>{},oncdhwrite=()=>{},onchange=()=>{}}:{mode?:'indexers'|'download-clients'|'all';active?:boolean;relatedWrite?:SettingsWriteState;tagVersions?:Record<MediaDomain,number>;providerVersion?:number;request?:{domain:MediaDomain;nonce:number}|null;onnavigate?:(nonce:number,accepted:boolean)=>void;onwrite?:(state:SettingsWriteState)=>void;oncdhwrite?:(state:SettingsWriteState)=>void;onchange?:()=>void}=$props();
  let mappingWrite=$state<SettingsWriteState>('idle'),optionsWrite=$state<SettingsWriteState>('idle'),batchWrite=$state<SettingsWriteState>('idle'),cdhWrite=$state<SettingsWriteState>('idle');
  $effect(()=>oncdhwrite(cdhWrite));
  async function discard(){return !busy&&batchWrite==='idle'&&relatedWrite==='idle'&&cdhWrite==='idle'&&(!dirty||await confirmAction('Discard unsaved provider changes?'));}
  let pendingCreation=$state<PendingProvider|null>(null);
  let page: ApiPage<Provider> | null = $state(null), templates: ProviderTemplate[] = $state([]), selected: Provider | null = $state(null);
  const visibleTemplates=$derived(mode==='indexers'?templates.filter(t=>!isClientImplementation(t.implementation)):mode==='download-clients'?templates.filter(t=>isClientImplementation(t.implementation)):templates);
  const visibleItems=$derived.by<Provider[]>(()=>{const items=(page as ApiPage<Provider>|null)?.items??[];return mode==='indexers'?items.filter(p=>!isDownloadClient(p)):mode==='download-clients'?items.filter(p=>isDownloadClient(p)):items;});
  const modeHeading=$derived(mode==='indexers'?tr('Indexers'):mode==='download-clients'?tr('Download clients'):tr('Providers'));
  const modeDescription=$derived(mode==='indexers'?tr('Configure TV and movie indexers and global indexer options.'):mode==='download-clients'?tr('Configure TV and movie download clients, completed download handling and remote path mappings.'):tr('Configure indexers and download clients for TV, movies or both.'));
  const newButtonLabel=$derived(mode==='indexers'?tr('New indexer'):mode==='download-clients'?tr('New download client'):tr('New provider'));
  let editing = $state(false), implementation = $state<ProviderImplementation>('torznab'), name = $state(''), endpoint = $state(''), priority = $state(1);
  const domains=['tv','movies'] as const;
  const labels={torrentblackhole:'Torrent Blackhole',usenetblackhole:'Usenet Blackhole',pneumatic:'Pneumatic',torznab:'Torznab',newznab:'Newznab',torrentrss:FEED_INFO.label,qbittorrent:'qBittorrent',sabnzbd:'SABnzbd',nzbvortex:'NZBVortex',usenetdownloadstation:'Download Station (Usenet)',nzbget:'NZBGet',transmission:'Transmission',vuze:'Vuze',deluge:'Deluge',rtorrent:'rTorrent',utorrent:'uTorrent',aria2:'Aria2',flood:'Flood',downloadstation:'Download Station',rqbit:'RQBit',freebox:'Freebox OS',hadouken:'Hadouken',tribler:'Tribler'};
  const template = $derived(templates.find(item => item.implementation === implementation));
  let schemaError=$state(''),schemaLoading=$state(false),listError=$state(''),requestedOffset=$state(0);
  let clients=$state<Provider[]>([]),bindingError=$state('');
  let backoff=$state<string[]>([]),checkingBackoff=$state(false);
  let tv = $state(true), movies = $state(false), tvCategories = $state(''), animeCategories = $state(''), movieCategories = $state(''), tvCategory = $state(''), movieCategory = $state('');
  let tvOptions=$state(indexerOptions(null)), movieOptions=$state(indexerOptions(null));
  let standardAnime=$state(false),removeYear=$state(false),movieFlags=$state<number[]>([]);
  const usenetPriorities:{value:UsenetPriority;label:string}[]=[{value:'default',label:'Client default'},{value:'paused',label:'Paused'},{value:'low',label:'Low'},{value:'normal',label:'Normal'},{value:'high',label:'High'},{value:'force',label:'Force'}];
  let usenetPriority=$state<Record<MediaDomain,{recent:UsenetPriority;older:UsenetPriority}>>({tv:{recent:'default',older:'default'},movies:{recent:'default',older:'default'}});
  // NZBGet: a category and NZBGet's own job priority scale per domain, plus add-paused.
  const nzbgetPriorities:{value:NzbgetPriority;label:string}[]=[{value:'very_low',label:'Very low'},{value:'low',label:'Low'},{value:'normal',label:'Normal'},{value:'high',label:'High'},{value:'very_high',label:'Very high'},{value:'force',label:'Force'}];
  let nzbgetPriority=$state<Record<MediaDomain,{recent:NzbgetPriority;older:NzbgetPriority}>>({tv:{recent:'normal',older:'normal'},movies:{recent:'normal',older:'normal'}});
  let watchFolder=$state(''), saveMagnets=$state(false), magnetExtension=$state('.magnet'), blackholeReadOnly=$state(true);
  const isBlackhole=$derived(implementation==='torrentblackhole'||implementation==='usenetblackhole'||implementation==='pneumatic');
  const isNzbget=$derived(implementation==='nzbget');
  // Trackers (indexer breadth): per-domain RSS/search policy, minimum seeders and tracker-native category ids, plus a
  // write-only credential shape that depends on the tracker (feed bundle, API key or account pair).
  const tracker=$derived(implementation==='torrentrss'?FEED_INFO:isTrackerImplementation(implementation)?TRACKERS[implementation]:null);
  let trk=$state<Record<MediaDomain,TrackerDraft>>({tv:trackerDraft(null,FEED_INFO),movies:trackerDraft(null,FEED_INFO)});
  let trkSecrets=$state<TrackerSecrets>({apiKey:'',username:'',password:'',cookie:'',tvParameters:'',movieParameters:''});
  function fillTracker(scopes:{tv:TrackerScope|null;movies:TrackerScope|null}|null,kind:TrackerImplementation|'torrentrss'){
    const info=kind==='torrentrss'?FEED_INFO:TRACKERS[kind];
    const defaults=template?.defaults.kind==='tracker'||template?.defaults.kind==='feed'?template.defaults:null;
    trk={tv:trackerDraft(scopes?.tv,info,defaults?.tv),movies:trackerDraft(scopes?.movies,info,defaults?.movies)};
  }
  // Deluge (label-isolated torrent client): a lowercase label, queue placement and add-paused per domain.
  const isLabel=$derived(implementation==='deluge'||implementation==='rtorrent'||implementation==='utorrent'||implementation==='aria2'||implementation==='flood'||implementation==='downloadstation'||implementation==='freebox'||implementation==='hadouken'||implementation==='tribler'||implementation==='rqbit');
  const isClient=$derived(isClientImplementation(implementation));
  // Transmission: per-domain placement (category subfolder/label or absolute directory), queue
  // priority and add-paused; the endpoint is composed from host, port, SSL and URL base.
  const queuePriorities:{value:TorrentQueuePriority;label:string}[]=[{value:'last',label:'Last (queue order)'},{value:'first',label:'First (top of queue)'}];
  let placement=$state<Record<MediaDomain,TorrentPlacement['strategy']>>({tv:'category',movies:'category'}),tvDirectory=$state(''),movieDirectory=$state('');
  let torrentPriority=$state<Record<MediaDomain,{recent:TorrentQueuePriority;older:TorrentQueuePriority}>>({tv:{recent:'last',older:'last'},movies:{recent:'last',older:'last'}});
  let addPaused=$state<Record<MediaDomain,boolean>>({tv:false,movies:false});
  let uploadNzb=$state({tv:false,movies:false});
  let labelOptions=$state({tv:labelDraft(),movies:labelDraft()});
  let qbit=$state({tv:qbitDraft(),movies:qbitDraft()});
  let txImported=$state({tv:'',movies:''});
  let freeboxDirectory=$state('');
  let rqRoot=$state('');
  let triblerHops=$state(1), triblerSafe=$state(true), triblerDirectory=$state('');
  let txHost=$state(''),txPort=$state(TRANSMISSION_DEFAULT_PORT),txSsl=$state(false),txUrlBase=$state(TRANSMISSION_DEFAULT_URL_BASE);
  const isTransmission=$derived(implementation==='transmission'||implementation==='vuze');
  const txEndpoint=$derived(transmissionEndpoint({host:txHost,port:Number(txPort),useSsl:txSsl,urlBase:txUrlBase}));
  function fillTransmission(scope:TransmissionScope|null|undefined,domain:MediaDomain){
    placement[domain]=scope?.placement.strategy??'category';
    txImported[domain]=scope?.imported_category??'';
    const category=scope?.placement.strategy==='category'?scope.placement.category:'',directory=scope?.placement.strategy==='directory'?scope.placement.directory:'';
    if(domain==='tv'){tvCategory=category;tvDirectory=directory;}else{movieCategory=category;movieDirectory=directory;}
    torrentPriority[domain]={recent:scope?.recent_priority??'last',older:scope?.older_priority??'last'};addPaused[domain]=scope?.add_paused??false;
  }
  let clientTags=$state<Record<MediaDomain,Tag[]>>({tv:[],movies:[]}),tvTags=$state<number[]>([]),movieTags=$state<number[]>([]);
  let tagLoading=$state(false),tagLoaded=$state(false),tagError=$state(''),loadedTagVersions=$state({tv:-1,movies:-1}),tagEpoch=0;
  const tagsStale=$derived(loadedTagVersions.tv!==tagVersions.tv||loadedTagVersions.movies!==tagVersions.movies);
  async function loadClientTags(){
    if(locked)return;const token=++tagEpoch,versions={...tagVersions};tagLoading=true;tagError='';
    const results=await Promise.all([listTags('tv'),listTags('movies')]);if(!alive||token!==tagEpoch)return;tagLoading=false;
    if(results[0].ok&&results[1].ok){clientTags={tv:results[0].data,movies:results[1].data};loadedTagVersions=versions;tagLoaded=true;}
    else{const failed=results.find(r=>!r.ok);tagError=failed&&!failed.ok?failed.error:'Tag catalog could not be read';}
  }
  let credentialAction = $state('preserve'), credentialKind = $state<'api_key' | 'username_password'>('api_key'), apiKey = $state(''), username = $state(''), password = $state('');
  let loading = $state(false), busy = $state(false), dirty = $state(false), confirmingDelete = $state(false), conflict = $state(false), uncertain = $state(false);
  function showMappings() {
    const mappings = document.querySelector<HTMLDetailsElement>('#remote-path-mappings');
    if (mappings) {
      mappings.open = true;
      mappings.querySelector('summary')?.focus();
    }
  }
  let error = $state(''), notice = $state(''), testResult: ProviderTestResult | ProviderDraftResult | null = $state(null);
  const providerOwnWrite=$derived<SettingsWriteState>(busy?'busy':uncertain?'uncertain':batchWrite!=='idle'?batchWrite:mappingWrite!=='idle'?mappingWrite:optionsWrite);
  $effect(()=>onwrite(mode==='download-clients'&&cdhWrite!=='idle'?cdhWrite:providerOwnWrite));
  const providerLocked=$derived(busy||uncertain||relatedWrite!=='idle'||batchWrite!=='idle'||cdhWrite!=='idle');
  const locked=$derived(providerLocked||mappingWrite!=='idle'||optionsWrite!=='idle');
  const cannotSubmit=$derived(locked||loading||conflict||!template||(isClient&&(!tagLoaded||tagLoading||tagsStale||!!tagError)));
  const clientListLocked=$derived(loading||busy||relatedWrite!=='idle'||batchWrite!=='idle'||cdhWrite!=='idle');
  async function refreshAfterBatch(){
    if(!alive)return;
    testResult=null;notice='';confirmingDelete=false;
    await load(page?.offset??0,true);
    if(alive)onchange();
  }
  let alive = true, selectionVersion = 0, listVersion = 0;
  function clearSecrets() { apiKey = ''; username = ''; password = ''; trkSecrets={apiKey:'',username:'',password:'',cookie:'',tvParameters:'',movieParameters:''}; }
  function fill(item: Provider | null) {
    pendingCreation=null;selected = item; editing = true; confirmingDelete = false; conflict = false; uncertain = false; error = ''; notice = ''; testResult = null; clearSecrets(); credentialAction = 'preserve';
    bindingError='';backoff=[];checkingBackoff=false;
    if (item) {
      const movieScope=item.settings.movies;
      movieFlags=movieScope&&'required_flags' in movieScope?movieScope.required_flags??[]:[];
      if(item.settings.implementation==='tribler'){
        triblerHops=item.settings.anonymity_level;
        triblerSafe=item.settings.safe_seeding;
        triblerDirectory=item.settings.directory??'';
      }
      if(item.settings.implementation==='usenetdownloadstation'){
        tvDirectory=item.settings.tv?.directory??'';
        movieDirectory=item.settings.movies?.directory??'';
      }
      freeboxDirectory=item.settings.implementation==='freebox'?item.settings.directory??'':'';
      rqRoot=item.settings.implementation==='rqbit'?item.settings.download_root??'':'';
      implementation = item.settings.implementation; name = item.name; endpoint = 'handoff_folder' in item.settings ? item.settings.handoff_folder : item.settings.endpoint;
      watchFolder='watch_folder' in item.settings ? item.settings.watch_folder : '';
      saveMagnets=item.settings.implementation==='torrentblackhole' && item.settings.save_magnet_files;
      magnetExtension=item.settings.implementation==='torrentblackhole' ? (item.settings.magnet_file_extension ?? '.magnet') : '.magnet';
      blackholeReadOnly=item.settings.implementation==='torrentblackhole' ? (item.settings.read_only ?? true) : true;
      priority = item.priority; tv = !!item.settings.tv; movies = !!item.settings.movies;
      if(item.settings.implementation==='sabnzbd'||item.settings.implementation==='nzbget'){
        uploadNzb={tv:item.settings.tv?.upload_nzb??false,movies:item.settings.movies?.upload_nzb??false};
      }
      if ((item.settings.implementation === 'transmission' || item.settings.implementation === 'vuze')) {const address=parseTransmissionEndpoint(item.settings.endpoint);txHost=address?.host??'';txPort=address?.port??TRANSMISSION_DEFAULT_PORT;txSsl=address?.useSsl??false;txUrlBase=address?.urlBase??'';tvTags=[...(item.settings.tv?.tags??[])];movieTags=[...(item.settings.movies?.tags??[])];fillTransmission(item.settings.tv,'tv');fillTransmission(item.settings.movies,'movies');tvCategories = ''; animeCategories = ''; movieCategories = '';}
      else if (item.settings.implementation === 'deluge' || item.settings.implementation === 'rtorrent' || item.settings.implementation === 'utorrent' || item.settings.implementation === 'aria2' || item.settings.implementation === 'flood' || item.settings.implementation === 'downloadstation' || item.settings.implementation === 'freebox' || item.settings.implementation === 'hadouken' || item.settings.implementation === 'tribler' || item.settings.implementation === 'rqbit') {
        const {tv:series,movies:films}=item.settings;
        tvTags=[...(series?.tags??[])];movieTags=[...(films?.tags??[])];
        tvCategory=series?.category??'';movieCategory=films?.category??'';
        labelOptions={tv:labelDraft(series),movies:labelDraft(films)};
        torrentPriority={tv:{recent:series?.recent_priority??'last',older:series?.older_priority??'last'},movies:{recent:films?.recent_priority??'last',older:films?.older_priority??'last'}};
        addPaused={tv:series?.add_paused??false,movies:films?.add_paused??false};
        tvCategories = ''; animeCategories = ''; movieCategories = '';
      }
      else if (item.settings.implementation === 'nzbget') {const tvScope=item.settings.tv, movieScope=item.settings.movies;tvTags=[...(tvScope?.tags??[])];movieTags=[...(movieScope?.tags??[])];tvCategory = tvScope?.category ?? ''; movieCategory = movieScope?.category ?? ''; nzbgetPriority={tv:{recent:tvScope?.recent_priority??'normal',older:tvScope?.older_priority??'normal'},movies:{recent:movieScope?.recent_priority??'normal',older:movieScope?.older_priority??'normal'}}; addPaused={tv:tvScope?.add_paused??false,movies:movieScope?.add_paused??false}; tvCategories = ''; animeCategories = ''; movieCategories = '';}
      else if ((item.settings.implementation === 'torrentblackhole' || item.settings.implementation === 'usenetblackhole' || item.settings.implementation === 'pneumatic' || item.settings.implementation === 'sabnzbd' || item.settings.implementation === 'nzbvortex' || item.settings.implementation === 'usenetdownloadstation')) {const tvScope=item.settings.tv, movieScope=item.settings.movies;tvTags=[...(tvScope?.tags??[])];movieTags=[...(movieScope?.tags??[])];tvCategory = tvScope?.category ?? ''; movieCategory = movieScope?.category ?? ''; usenetPriority={tv:{recent:tvScope?.recent_priority??'default',older:tvScope?.older_priority??'default'},movies:{recent:movieScope?.recent_priority??'default',older:movieScope?.older_priority??'default'}}; tvCategories = ''; animeCategories = ''; movieCategories = '';}
      else if (item.settings.implementation === 'qbittorrent') {
        const {tv:series,movies:films}=item.settings;
        tvTags=[...(series?.tags??[])];movieTags=[...(films?.tags??[])];
        tvCategory=series?.category??'';movieCategory=films?.category??'';
        const preset=template?.defaults.kind==='download_client'?template.defaults:null;
        qbit={tv:qbitDraft(series??preset),movies:qbitDraft(films??preset)};
        tvCategories = ''; animeCategories = ''; movieCategories = '';
      }
      else if (isTrackerImplementation(item.settings.implementation)||item.settings.implementation==='torrentrss') {fillTracker(item.settings as {tv:TrackerScope|null;movies:TrackerScope|null},item.settings.implementation);tvCategories = ''; animeCategories = ''; movieCategories = ''; tvCategory = ''; movieCategory = '';}
      else if (item.settings.implementation === 'torznab' || item.settings.implementation === 'newznab') {
        tvOptions=indexerOptions(item.settings.tv);movieOptions=indexerOptions(item.settings.movies);
        standardAnime=item.settings.tv?.anime_standard_format_search??false;removeYear=item.settings.movies?.remove_year??false;
        tvCategories = item.settings.tv?.categories.join(', ') ?? ''; animeCategories = item.settings.tv?.anime_categories.join(', ') ?? ''; movieCategories = item.settings.movies?.categories.join(', ') ?? ''; tvCategory = ''; movieCategory = '';
      }
    } else {name = ''; endpoint = ''; tv = true; movies = false; tvCategory = ''; movieCategory = ''; tvDirectory=''; movieDirectory=''; defaults();}
    credentialKind = implementation === 'qbittorrent' || (implementation === 'transmission' || implementation === 'vuze') || implementation === 'nzbget' || implementation === 'rtorrent' || implementation === 'utorrent' || implementation === 'flood' || (implementation === 'downloadstation' || implementation === 'usenetdownloadstation' || implementation === 'freebox' || implementation === 'hadouken' || implementation === 'rqbit') ? 'username_password' : 'api_key';
    dirty = !item;
  }
  function defaults() {
    const current = templates.find(item => item.implementation === implementation);
    tvTags=[];movieTags=[];
    const preset=current?.defaults.kind==='download_client'?current.defaults:null;
    qbit={tv:qbitDraft(preset),movies:qbitDraft(preset)};
    labelOptions={tv:labelDraft(),movies:labelDraft()};
    txImported={tv:'',movies:''};tvDirectory='';movieDirectory='';
    uploadNzb={tv:false,movies:false};
    const usenet=current?.defaults.kind==='usenet_client'?current.defaults:null;
    usenetPriority={tv:{recent:usenet?.recent_priority??'default',older:usenet?.older_priority??'default'},movies:{recent:usenet?.recent_priority??'default',older:usenet?.older_priority??'default'}};
    const nzb=current?.defaults.kind==='nzbget_client'?current.defaults:null;
    nzbgetPriority={tv:{recent:nzb?.recent_priority??'normal',older:nzb?.older_priority??'normal'},movies:{recent:nzb?.recent_priority??'normal',older:nzb?.older_priority??'normal'}};
    const torrent=current?.defaults.kind==='transmission_client'||current?.defaults.kind==='label_torrent_client'?current.defaults:null;
    torrentPriority={tv:{recent:torrent?.recent_priority??'last',older:torrent?.older_priority??'last'},movies:{recent:torrent?.recent_priority??'last',older:torrent?.older_priority??'last'}};
    addPaused={tv:torrent?.add_paused??nzb?.add_paused??false,movies:torrent?.add_paused??nzb?.add_paused??false};placement={tv:'category',movies:'category'};
    freeboxDirectory='';
    if(implementation==='freebox' && !endpoint)endpoint=current?.defaults.kind==='label_torrent_client'?current.defaults.endpoint_hint:'https://mafreebox.freebox.fr:443/api/v1';
    rqRoot='';watchFolder='';saveMagnets=false;magnetExtension='.magnet';blackholeReadOnly=true;txHost='';txPort=TRANSMISSION_DEFAULT_PORT;txSsl=false;txUrlBase=TRANSMISSION_DEFAULT_URL_BASE;
    const indexer=current?.defaults.kind==='indexer'?current.defaults:null;
    tvOptions=indexerOptions(indexer?.tv);movieOptions=indexerOptions(indexer?.movies);
    standardAnime=indexer?.tv.anime_standard_format_search??false;removeYear=indexer?.movies.remove_year??false;
    movieFlags=(current?.defaults.kind==='tracker'||current?.defaults.kind==='feed'?current.defaults:indexer)?.movies.required_flags??[];
    if(implementation==='tribler'){tv=true;movies=false;triblerDirectory='';triblerHops=1;triblerSafe=true;}
    priority = current?.priority ?? 1;bindingError='';
    if(isTrackerImplementation(implementation)||implementation==='torrentrss'){const info=implementation==='torrentrss'?FEED_INFO:TRACKERS[implementation];fillTracker(null,implementation);tv=info.tv;movies=!info.tv&&info.movies;}
    tvCategories=indexer?.tv.categories.join(', ')??'';
    animeCategories=indexer?.tv.anime_categories.join(', ')??'';
    movieCategories=indexer?.movies.categories.join(', ')??'';
  }
  function changeImplementation() {clearSecrets(); credentialKind = implementation === 'qbittorrent' || (implementation === 'transmission' || implementation === 'vuze') || implementation === 'nzbget' || implementation === 'rtorrent' || implementation === 'utorrent' || implementation === 'flood' || (implementation === 'downloadstation' || implementation === 'usenetdownloadstation' || implementation === 'freebox' || implementation === 'hadouken' || implementation === 'rqbit') ? 'username_password' : 'api_key'; credentialAction = requiresCredentials(implementation) ? 'replace' : 'preserve'; defaults(); dirty = true;}
  async function loadSchema(){
    schemaLoading=true;schemaError='';
    const results=await Promise.all([getProviderSchema('tv','indexer'),getProviderSchema('tv','download_client')]);
    if(!alive)return;
    schemaLoading=false;
    templates=results.flatMap(result=>result.ok?result.data.templates:[]).filter(t=>t.implementation!=='torrentrss'||t.defaults.kind==='feed');
    const failed=results.find(result=>!result.ok);
    if(failed&&!failed.ok)schemaError=failed.error;
  }
  function scopeBinding(domain:MediaDomain):{download_client_id:string|null}{
    return tracker?trk[domain]:(domain==='tv'?tvOptions:movieOptions);
  }
  // Keep choices across pages, but refresh both selected IDs even when they are off-page.
  async function refreshClients(items:Provider[],reset=false){
    const bindingEditor=editing&&!uncertain&&isIndexerImplementation(implementation);
    const ids=new Set<string>();
    if(bindingEditor){
      if(tv&&scopeBinding('tv').download_client_id)ids.add(scopeBinding('tv').download_client_id!);
      if(movies&&scopeBinding('movies').download_client_id)ids.add(scopeBinding('movies').download_client_id!);
    }
    for(const item of items)ids.delete(item.id);
    const reads=ids.size?await Promise.all(Array.from(ids,id=>getProvider(id))):[];
    if(!alive)return false;
    const failed=reads.find(r=>!r.ok&&r.status!==404);
    if(failed&&!failed.ok){bindingError=`Could not verify the client binding: ${failed.error} Refresh providers to retry.`;return false;}
    const fetched=reads.flatMap(r=>r.ok?[r.data]:[]);
    clients=mergeProviderPages(reset?[]:clients.filter(c=>!ids.has(c.id)),[...items,...fetched].filter(isDownloadClient));
    bindingError='';
    if(!bindingEditor)return true;
    for(const domain of domains){
      const options=scopeBinding(domain);
      if(!(domain==='tv'?tv:movies))continue;
      const saved=indexerScope(selected,domain)?.download_client_id??null;
      const valid=clientBinding(options.download_client_id,saved,clients,domain,implementation);
      if(valid!==options.download_client_id){
        options.download_client_id=valid;
        bindingError+=`${domain==='tv'?'TV':'Movie'} client is no longer eligible. ${valid?'The saved binding was restored.':'The selection was cleared.'} Review before saving. `;
        testResult=null;notice='';
      }
    }
    return !bindingError;
  }
  let clientOffset = $state<number | null>(null);
  let clientLoadError = $state('');
  let loadingClients = $state(false);
  async function loadClientChoices(offset: number, version = listVersion) {
    loadingClients = true;
    clientLoadError = '';
    const result = await listProviders(offset, undefined, 'download_client');
    if (!alive || version !== listVersion) return;
    loadingClients = false;
    if (!result.ok) {
      clientOffset = offset;
      clientLoadError = result.error;
      return;
    }
    const next = result.data;
    clientOffset = next.offset + next.limit < next.total ? next.offset + next.limit : null;
    await refreshClients(next.items, offset === 0);
  }
  async function load(offset=0,refresh=false):Promise<void> {
    const version=++listVersion;
    loading=true;listError='';requestedOffset=offset;
    const kindFilter = mode==='indexers'?'indexer':mode==='download-clients'?'download_client':undefined;
    const result=await listProviders(offset, undefined, kindFilter);
    if(!alive||version!==listVersion)return;
    if(!result.ok){listError=result.error;loading=false;return;}
    const next=result.data;
    if(next.offset>0&&next.offset>=next.total){
      return load(Math.max(0,Math.ceil(next.total/next.limit)-1)*next.limit,refresh);
    }
    page=next;
    if(selected&&!uncertain){
      const row=next.items.find(item=>item.id===selected?.id);
      const current=row?{ok:true as const,data:row}:refresh?await getProvider(selected.id):null;
      if(!alive||version!==listVersion)return;
      if(current&&!current.ok&&current.status!==404)listError=`Could not check the saved revision: ${current.error}`;
      else if(current&&(!current.ok||current.data.revision!==selected.revision)){
        testResult=null;notice='';backoff=[];
        if(dirty){conflict=true;error='Provider changed or was removed. Reload the saved provider before editing or testing again.';}
        else if(current.ok){fill(current.data);notice='Loaded the newer saved revision.';onchange();}
        else{selected=null;editing=false;clearSecrets();notice='Provider is no longer present.';onchange();}
      }else if(current?.ok&&!dirty)selected=current.data;
    }
    if (mode === 'indexers') await loadClientChoices(0, version);
    else await refreshClients(next.items,refresh);
    if(alive&&version===listVersion)loading=false;
  }
  async function checkBackoff(){
    const item=selected;
    if(!item||checkingBackoff)return;
    checkingBackoff=true;backoff=[];
    const summaries=await Promise.all(domains.filter(domain=>item.settings[domain]).map(async domain=>{
      const result=await getHealth(domain);
      return `${domain==='tv'?'TV':'Movies'}: ${result.ok?backoffSummary(result.data,domain,isDownloadClient(item)):`Health unavailable. ${result.error}`}`;
    }));
    if(!alive||selected!==item)return;
    checkingBackoff=false;backoff=summaries;
  }
  async function select(id: string) {
    if(uncertain&&selected&&id!==selected.id){error='Reload the provider with the unresolved write before selecting another provider.';return;}
    if (!await discard()) return;
    const version=++selectionVersion;busy=true;error='';
    const result=await readDownloadHandling(id);
    if(!alive||version!==selectionVersion)return;
    if(!result.ok){busy=false;error=result.error;return;}
    const item=result.data.provider;
    if(uncertain&&!selected&&pendingCreation){
      if(!item||!matchesPendingProvider(item,pendingCreation)){busy=false;error='This saved provider does not match the pending creation. Review matching records; another creation will not be sent.';return;}
      if(!await confirmAction(`Adopt saved provider ${id} to resolve the unknown creation? Matching configuration does not prove this request created it. Review any duplicate records separately.`)){busy=false;return;}
    }
    if(item){
      fill(item);
      if(isIndexer(item))await refreshClients(page?.items??[]);
    }else{selected=null;editing=false;dirty=false;uncertain=false;conflict=false;clearSecrets();notice='Provider is no longer present; related settings checked.';}
    busy=false;onchange();
  }
  function categories(value: string): number[] | null {
    if (!value.trim()) return [];
    const parts = value.split(',').map(part => part.trim());
    if (parts.length > 64 || parts.some(part => !/^[1-9]\d*$/.test(part))) return null;
    const numbers = parts.map(Number);
    return numbers.some(id => !Number.isSafeInteger(id) || id > 2147483647) || new Set(numbers).size !== numbers.length ? null : numbers;
  }
  function downloadScope(domain:MediaDomain,category:string,tags:number[]):DownloadScope {
    const {imported_category,add_tags,use_inactive_seeding_time,...options}=qbit[domain];
    return {...options,category,tags,imported_category:imported_category||null,add_tags:domain==='tv'&&add_tags,
      ...(domain==='tv'&&use_inactive_seeding_time?{use_inactive_seeding_time:true}:{})};
  }
  function usenetScope(domain:MediaDomain,category:string,tags:number[]):UsenetScope {
    const {recent,older}=usenetPriority[domain];
    const directory=(domain==='tv'?tvDirectory:movieDirectory).trim();
    return {category:category.trim(),tags,recent_priority:recent,older_priority:older,
      ...(implementation==='usenetdownloadstation'&&directory?{directory}:{}),
      ...(implementation==='sabnzbd'&&uploadNzb[domain]?{upload_nzb:true}:{})};
  }
  function input(enabled:boolean): ProviderInput | null {
    if (!tv && !movies) {error = 'Enable at least one media scope.'; return null;}
    let settings: ProviderSettings;
    const required_flags=movieFlags.length?movieFlags:undefined;
    let trackerCreds:ProviderInput['credentials']|undefined;
    if (implementation==='torrentblackhole'||implementation==='usenetblackhole'||implementation==='pneumatic') {
      const scope=(category:string,tags:number[])=>({category,tags,recent_priority:'default' as const,older_priority:'default' as const});
      const folders={handoff_folder:endpoint,watch_folder:watchFolder,tv:tv?scope(tvCategory,tvTags):null,movies:movies?scope(movieCategory,movieTags):null};
      settings=implementation==='torrentblackhole'?{implementation,...folders,save_magnet_files:saveMagnets,magnet_file_extension:magnetExtension.trim()||'.magnet',read_only:blackholeReadOnly}:{implementation,...folders};
    } else if (isTrackerImplementation(implementation)||implementation==='torrentrss') {
      const info=implementation==='torrentrss'?FEED_INFO:TRACKERS[implementation];
      if ((tv&&!info.tv)||(movies&&!info.movies)) {error = `${info.label} does not serve that media scope.`; return null;}
      const build=(domain:MediaDomain)=>implementation==='torrentrss'?feedScope(trk[domain],domain):trackerScope(trk[domain],info,domain);
      const tvScope=tv?build('tv'):null, movieScope=movies?build('movies'):null;
      if(tvScope&&'problem' in tvScope){error=`TV: ${tvScope.problem}`;return null;}
      if(movieScope&&'problem' in movieScope){error=`Movie: ${movieScope.problem}`;return null;}
      settings = {implementation, endpoint, tv:tvScope?.scope??null, movies:movieScope?{...movieScope.scope,required_flags}:null} as ProviderSettings;
      if(credentialAction==='replace'){
        const result=trackerCredentials(info,trkSecrets,{tv,movies});
        if('problem' in result){error=result.problem;return null;}
        if(!result.credentials&&selected?.has_credentials){error='Enter replacement credentials or choose Clear entire credential bundle.';return null;}
        trackerCreds=result.credentials;
      }
    } else if ((implementation === 'transmission' || implementation === 'vuze')) {
      if(!tagLoaded||tagLoading||tagsStale||tagError){error='Reload the client tag choices before saving.';return null;}
      if(!txEndpoint){error='Enter a host name or address, a port between 1 and 65535 and a URL base such as /transmission.';return null;}
      const placed=(domain:MediaDomain):TorrentPlacement=>placement[domain]==='category'?{strategy:'category',category:(domain==='tv'?tvCategory:movieCategory).trim()}:{strategy:'directory',directory:(domain==='tv'?tvDirectory:movieDirectory).trim()};
      for(const domain of [tv?'tv':null,movies?'movies':null].filter((d):d is MediaDomain=>d!==null)){const problem=transmissionPlacementProblem(placed(domain));if(problem){error=`${domain==='tv'?'TV':'Movie'} placement: ${problem}`;return null;}}
      const conflict=tv&&movies?transmissionPlacementConflict(placed('tv'),placed('movies')):null;if(conflict){error=conflict;return null;}
      const scope=(domain:MediaDomain,tags:number[]):TransmissionScope=>{
        const imported=(implementation==='transmission'||implementation==='vuze')&&placement[domain]==='category'?txImported[domain].trim():'';
        return {placement:placed(domain),recent_priority:torrentPriority[domain].recent,older_priority:torrentPriority[domain].older,
          add_paused:addPaused[domain],tags,...(imported?{imported_category:imported}:{})};
      };
      endpoint=txEndpoint;
      const scopes={tv:tv?scope('tv',tvTags):null, movies:movies?scope('movies',movieTags):null};
      settings = {implementation, endpoint:txEndpoint, ...scopes};
      const problem=torrentScopeConflict(implementation,scopes.tv,scopes.movies);
      if(problem){error=problem;return null;}
    } else if (implementation === 'deluge' || implementation === 'rtorrent' || implementation === 'utorrent' || implementation === 'aria2' || implementation === 'flood' || implementation === 'downloadstation' || implementation === 'freebox' || implementation === 'hadouken' || implementation === 'tribler' || implementation === 'rqbit') {
      if(!tagLoaded||tagLoading||tagsStale||tagError){error='Reload the client tag choices before saving.';return null;}
      const explicitDirectory = implementation==='freebox' && !!freeboxDirectory;
      if(implementation==='freebox'){
        if(explicitDirectory && tv && movies){error='A Freebox destination directory belongs to one scope. Clear it to share this client.';return null;}
        if(explicitDirectory && (!freeboxDirectory.startsWith('/') || freeboxDirectory.slice(1).split('/').some(part=>!part || part==='.' || part==='..') || /[:\\]/.test(freeboxDirectory))){
          error='Enter an absolute Freebox destination without a trailing slash.';return null;
        }
        if(!explicitDirectory && [tv?tvCategory:null,movies?movieCategory:null].some(c=>c!==null && !/^\.?[a-z-]+$/.test(c.trim()))){
          error='Freebox categories allow lowercase letters, hyphens and an optional leading dot.';return null;
        }
      }
      for(const [on,label,who] of [[tv,explicitDirectory?'freebox':implementation==='tribler'&&triblerDirectory?'tribler':tvCategory,'TV'],[movies,explicitDirectory?'freebox':movieCategory,'Movie']] as const){if(on&&!/^[a-z0-9._-]{1,64}$/.test(label.trim())){error=`${who} label: use 1 to 64 lowercase letters, digits, dots, underscores or hyphens (Deluge's Label plugin accepts nothing else, and the other label clients share the rule).`;return null;}}
      if (tv && movies && tvCategory.trim() === movieCategory.trim()) {error = 'TV and movie labels must differ so each domain only sees its own downloads.'; return null;}
      const scope=(domain:MediaDomain,category:string,tags:number[])=>labelScope(implementation,labelOptions[domain],{
        category:category.trim(),tags,recent_priority:torrentPriority[domain].recent,older_priority:torrentPriority[domain].older,add_paused:addPaused[domain],
      });
      const series=tv?scope('tv',explicitDirectory?'freebox':implementation==='tribler'&&triblerDirectory?'tribler':tvCategory,tvTags):null;
      const films=movies?scope('movies',explicitDirectory?'freebox':movieCategory,movieTags):null;
      if(series&&'problem' in series){error=`TV: ${series.problem}`;return null;}
      if(films&&'problem' in films){error=`Movie: ${films.problem}`;return null;}
      const scopes={tv:series?.scope??null,movies:films?.scope??null};
      const problem=torrentScopeConflict(implementation,scopes.tv,scopes.movies);
      if(problem){error=problem;return null;}
      if(implementation==='freebox'){
        settings={implementation,endpoint,directory:freeboxDirectory||null,...scopes};
      }else if(implementation==='tribler'){
        if(!Number.isInteger(triblerHops)||triblerHops<0||triblerHops>2147483647){error='Enter a nonnegative integer for anonymity hops.';return null;}
        settings={implementation,endpoint,...scopes,directory:triblerDirectory||null,safe_seeding:triblerSafe,anonymity_level:triblerHops};
      }else if(implementation==='rqbit'){
        const root=rqRoot.trim();
        if(root&&(!root.startsWith('/') || root.slice(1).split('/').some(p=>!p || p==='.' || p==='..'))){error='Enter an absolute RQBit download root without a trailing slash, or leave blank to use the daemon default.';return null;}
        settings={implementation,endpoint,download_root:root||null,...scopes};
      } else settings={implementation,endpoint,...scopes};
    } else if (implementation === 'nzbget') {
      if(!tagLoaded||tagLoading||tagsStale||tagError){error='Reload the client tag choices before saving.';return null;}
      if (tv && movies && tvCategory.trim().toLowerCase() === movieCategory.trim().toLowerCase()) {error = 'TV and movie categories must differ so each domain only sees its own downloads.'; return null;}
      const scope=(domain:MediaDomain,category:string,tags:number[]):NzbgetScope=>({category:category.trim(),tags,recent_priority:nzbgetPriority[domain].recent,older_priority:nzbgetPriority[domain].older,add_paused:addPaused[domain],...(uploadNzb[domain]?{upload_nzb:true}:{})});
      settings = {implementation, endpoint, tv:tv?scope('tv',tvCategory,tvTags):null, movies:movies?scope('movies',movieCategory,movieTags):null};
    } else if ((implementation === 'sabnzbd' || implementation === 'nzbvortex' || implementation === 'usenetdownloadstation')) {
      if(!tagLoaded||tagLoading||tagsStale||tagError){error='Reload the client tag choices before saving.';return null;}
      if (tv && movies && tvCategory.trim().toLowerCase() === movieCategory.trim().toLowerCase()) {error = 'TV and movie categories must differ so each domain only sees its own downloads.'; return null;}
      settings={implementation,endpoint,tv:tv?usenetScope('tv',tvCategory,tvTags):null,movies:movies?usenetScope('movies',movieCategory,movieTags):null};
    } else if (implementation === 'qbittorrent') {
      if(!tagLoaded||tagLoading||tagsStale||tagError){error='Reload the client tag choices before saving.';return null;}
      settings={implementation,endpoint,tv:tv?downloadScope('tv',tvCategory,tvTags):null,movies:movies?downloadScope('movies',movieCategory,movieTags):null};
      const problem=torrentScopeConflict(implementation,settings.tv,settings.movies);
      if(problem){error=problem;return null;}
    } else {
      const tvIds = categories(tvCategories), animeIds = categories(animeCategories), movieIds = categories(movieCategories);
      if ((tv && (!tvIds || !animeIds)) || (movies && !movieIds)) {error = 'Categories must be distinct positive numeric IDs separated by commas (maximum 64 per field).'; return null;}
      if(tv&&!tvIds?.length&&!animeIds?.length){error='Enter at least one TV or anime category advertised by this indexer.';return null;}
      if(movies&&!movieIds?.length){error='Enter at least one movie category advertised by this indexer.';return null;}
      const saved = selected && (selected.settings.implementation === 'torznab' || selected.settings.implementation === 'newznab') ? selected.settings : null;
      const defaults = template?.defaults.kind === 'indexer' ? template.defaults : null;
      if ((!saved?.tv && tv || !saved?.movies && movies) && !defaults) {error = 'Provider defaults are unavailable. Reload provider settings.'; return null;}
      settings = {implementation, endpoint,
        tv:tv ? {...(saved?.tv ?? defaults!.tv), ...tvOptions, categories:tvIds!, anime_categories:animeIds!, anime_standard_format_search:standardAnime} : null,
        movies:movies ? {...(saved?.movies ?? defaults!.movies), ...movieOptions, categories:movieIds!, remove_year:removeYear, required_flags} : null};
    }
    if (selected?.has_credentials && 'endpoint' in selected.settings && endpoint !== selected.settings.endpoint && credentialAction === 'preserve') {error = 'The endpoint changed. Explicitly replace or clear credentials before testing or saving to another destination.'; return null;}
    return {name,enabled,priority,settings,...(credentialAction==='clear'?{credentials:null}:credentialAction==='replace'?{
      credentials:trackerCreds!==undefined?trackerCreds:credentialKind==='username_password'?{kind:'username_password' as const,username,password}:{kind:'api_key' as const,api_key:apiKey},
    }:{})};
  }
  function changed(){
    dirty=true;confirmingDelete=false;testResult=null;notice='';
  }
  function savedNotice(saved:Provider) {
    if(saved.test_status==='failure')return `Provider saved${saved.enabled?' and enabled':''}, but these settings failed their last test${saved.last_test?.error_code?` (${saved.last_test.error_code.replaceAll('_',' ')})`:''}. Test it again before relying on it.`;
    return saved.test_status==='success'?'Provider saved. Its connection settings are unchanged since the last successful test.':'Provider saved. Test it to check the saved connection.';
  }
  async function submit(event:SubmitEvent) {
    event.preventDefault();
    if(cannotSubmit||!(event.submitter instanceof HTMLButtonElement))return;
    const action=event.submitter.value;
    const enabled=action==='draft'?selected?.enabled??false:action==='enable';
    if(action!=='draft'&&!dirty&&enabled===selected?.enabled)return;
    error='';notice='';testResult=null;confirmingDelete=false;
    const body=input(enabled);if(!body)return;
    const version=selectionVersion;busy=true;
    const indexer=isIndexerImplementation(implementation);
    if(indexer&&((tv&&scopeBinding('tv').download_client_id)||(movies&&scopeBinding('movies').download_client_id))&&!await refreshClients([])){busy=false;return;}
    if(action==='draft'){
      const source=selected?{id:selected.id,revision:selected.revision}:null;
      const result=await testProviderDraft({source,config:body});
      if(!alive||version!==selectionVersion)return;
      busy=false;
      if(!result.ok){
        conflict=!!source&&(result.code==='provider_revision_conflict'||result.status===404);
        error=`${result.error} ${conflict?'Reload the saved provider before testing again.':'No settings were saved.'}`;
        if(indexer&&result.code==='unsupported')error+=' Check that the indexer advertises the selected categories and supports these scopes.';
      }else if(source?result.data.source?.id!==source.id||result.data.source.revision!==source.revision:result.data.source!==null){
        error='Draft test did not match the selected provider revision.';
      }else{testResult=result.data;notice='Draft test passed. No settings were saved or enabled.';}
      return;
    }
    if(selected&&isClient){
      const waiting=await waitingDownloads(selected.id);
      if(!alive||version!==selectionVersion)return;
      if(!waiting.ok){busy=false;error=waiting.error;return;}
      const question=moveWarning(waiting.data.count,selected,body);
      if(question&&!await confirmAction(question)){busy=false;return;}
    }
    if(!selected){const {credentials:_,...publicConfig}=body;pendingCreation=publicConfig;}
    const result = selected ? await updateProvider(selected.id, {...body, revision:selected.revision}) : await createProvider(body);
    if (!alive || version !== selectionVersion) return;
    busy = false;
    if(result.ok){
      fill(result.data);notice=savedNotice(result.data);busy=true;
      const checked=await readDownloadHandling(result.data.id);
      if(!alive||version!==selectionVersion)return;
      busy=false;
      if(!checked.ok){uncertain=true;error='Provider saved, but related settings readback failed. Reload saved provider.';}
      else if(checked.data.provider?.revision!==result.data.revision){conflict=true;notice='';error='Provider changed after saving. Reload the saved provider.';}
      onchange();void load(page?.offset??0,true);
    }else{
      error=result.error;conflict=result.code==='provider_revision_conflict';uncertain=result.status===undefined||result.status>=500;
      if(uncertain||conflict)clearSecrets();
      if(uncertain)error+=' The response was lost or unreadable. Refresh the list and reload the saved provider before another save; the change may have committed.';
    }
  }
  async function test() {
    if (!selected || locked || loading || dirty || conflict) return;
    const id = selected.id, revision = selected.revision, version = selectionVersion; busy = true; error = ''; notice = ''; testResult = null;backoff=[];checkingBackoff=false;
    const result = await testProvider(id);
    if (!alive || version !== selectionVersion) return;
    // Read back even failed/uncertain tests: a response timeout does not erase an observation.
    const current = await getProvider(id);
    if (!alive || version !== selectionVersion) return;
    busy = false;
    if (!current.ok) {
      conflict=true;
      error=`${result.ok?'':`${result.error} `}Could not refresh the saved observation. Reload the saved provider to check it.`;
      return;
    }
    if (current.data.revision !== revision) {conflict = true; error = 'Provider changed during testing. Reload the saved provider before editing or testing again.'; return;}
    selected=current.data;backoff=[];
    if (result.ok && result.data.provider_id === id && result.data.revision === revision) {testResult = result.data; notice = 'Saved connection test completed.';}
    else error = result.ok ? 'Test result did not match the selected provider revision.' : `${/[.!?]$/.test(result.error.trim()) ? result.error.trim() : `${result.error.trim()}.`} The saved observation below may describe an earlier test; no successful result is assumed.`;
    if(!result.ok&&result.code==='unsupported'&&(implementation==='torznab'||implementation==='newznab'))error+=' Check that the indexer advertises the selected categories and supports these scopes.';
    void load(page?.offset ?? 0);
  }
  let waitingToDelete=$state(0);
  async function askDelete() {
    if(confirmingDelete){confirmingDelete=false;return;}
    waitingToDelete=0;
    if(selected&&isClient){
      const version=selectionVersion;busy=true;
      const waiting=await waitingDownloads(selected.id);
      if(!alive||version!==selectionVersion)return;
      busy=false;
      if(!waiting.ok){error=waiting.error;return;}
      waitingToDelete=waiting.data.count;
    }
    confirmingDelete=true;
  }
  async function remove() {
    if (!selected || locked || loading || !confirmingDelete || conflict) return;
    const id = selected.id, revision = selected.revision, version = selectionVersion; busy = true; error = ''; clearSecrets();
    const result = await deleteProvider(id, revision);
    if (!alive || version !== selectionVersion) return;
    busy = false; confirmingDelete = false;
    if(result.ok){busy=true;const checked=await readDownloadHandling(id);busy=false;if(checked.ok&&!checked.data.provider){selected=null;editing=false;dirty=false;notice='Provider configuration deleted. Media and remote downloads were not deleted.';}else{uncertain=true;error='Delete accepted; related settings readback failed. Reload saved provider.';}onchange();void load(0,true);}
    else {error = result.error; conflict = result.status === 409; uncertain = result.status===undefined||result.status>=500; if (uncertain) error += ' Deletion may have completed. Refresh the list before retrying.';}
  }
  // Mounting during a related settings write must not permanently skip the first
  // read. A failed read or a stale draft still requires explicit operator review.
  $effect(() => {
    if (isClient && !locked && !tagLoaded && !tagLoading && !tagError) void loadClientTags();
  });
  onMount(() => {
    alive = true; void load(); void loadSchema();
    return () => {alive = false; ++selectionVersion; ++listVersion; ++tagEpoch; clearSecrets();};
  });
</script>
<svelte:window onbeforeunload={event=>{if(dirty||busy||uncertain){event.preventDefault();event.returnValue='';}}} />

{#snippet binding(domain:MediaDomain,options:{download_client_id:string|null})}
  {@const label=domain==='tv'?'TV':'Movie'}
  {@const eligible=clients.filter(client=>eligibleDownloadClient(client,domain,implementation))}
  {@const bound=clients.find(client=>client.id===options.download_client_id)}
  {@const protocol=protocolOf(implementation)}
  <label>{label} {tr("bound download client")}
    <select bind:value={options.download_client_id} onchange={()=>bindingError=''}>
      <option value={null}>{tr("Any enabled")} {label} {tr("client")}</option>
      {#if options.download_client_id&&!eligible.some(client=>client.id===options.download_client_id)}
        <option value={options.download_client_id}>{tr("Saved client")} {bound?.name??options.download_client_id} ({!bound?'unavailable':!bound.enabled?'disabled':!bound.settings[domain]?'wrong scope':'protocol mismatch'})</option>
      {/if}
      {#each eligible as client(client.id)}<option value={client.id}>{client.name} {tr("· revision")} {client.revision}</option>{/each}
    </select>
  </label>
  {#if mode === 'indexers'}
    {#if clientLoadError}<p role="alert">{clientLoadError}</p>{/if}
    {#if clientOffset !== null}
      <button type="button" disabled={busy || loading || loadingClients} onclick={() => loadClientChoices(clientOffset ?? 0)}>
        {clientLoadError ? tr('Retry download client choices') : tr('Load more download client choices')}
      </button>
    {/if}
  {/if}
  {#if bound&&eligible.some(client=>client.id===bound.id)}
    <p>{scopeSummary(bound,domain)}</p>
  {:else if options.download_client_id}
    <p>{tr("Default downloads need this saved client. Choose a compatible")} {protocol} {tr("client or clear the binding.")}</p>
  {:else if !eligible.length&&!loading&&!listError}
    <p>{#if !clients.length}{tr("No download clients in the loaded providers.")}{:else if !clients.some(client=>client.settings[domain])}{tr("No client has a")} {label} {tr("scope.")}{:else if !clients.some(client=>client.settings[domain]&&client.enabled)}{tr("All")} {label} {tr("clients are disabled.")}{:else}{tr("No enabled")} {label} {tr("client matches the")} {protocol} {tr("protocol.")}{/if}{#if mode!=='indexers'&&page&&page.total>page.limit} Browse other provider pages for more choices.{/if}</p>
  {/if}
{/snippet}

{#snippet clientFields(domain:MediaDomain)}
  {@const label=domain==='tv'?'TV':'Movie'}
  {@const hasQueueOptions=isTransmission||(isLabel&&implementation!=='rqbit'&&implementation!=='tribler')}
  {@const noPriority=implementation==='downloadstation'||implementation==='flood'}
  {#if isTransmission}
    <label>{label} {tr("placement")}
      <select bind:value={placement[domain]}>
        <option value="category">{implementation==='vuze'?tr('Category subfolder'):tr('Category subfolder and label')}</option>
        <option value="directory">{tr("Download directory")}</option>
      </select>
    </label>
  {/if}
  {#if implementation==='usenetdownloadstation'}
    {#if domain==='tv'}<label>{tr("TV download directory")}<input bind:value={tvDirectory} maxlength="1024" placeholder="/downloads/tv" /></label>
    {:else}<label>{tr("Movie download directory")}<input bind:value={movieDirectory} maxlength="1024" placeholder="/downloads/movies" /></label>{/if}
  {/if}
  {#if isTransmission&&placement[domain]==='directory'}
    {#if domain==='tv'}<label>{tr("TV download directory")}<input bind:value={tvDirectory} required maxlength="1024" placeholder="/downloads/tv" /></label>
    {:else}<label>{tr("Movie download directory")}<input bind:value={movieDirectory} required maxlength="1024" placeholder="/downloads/movies" /></label>{/if}
  {:else if (implementation!=='tribler'||!triblerDirectory)&&(implementation!=='freebox'||!freeboxDirectory)}
    {#if domain==='tv'}<label>{tr("TV download category")}<input bind:value={tvCategory} required maxlength="64" /></label>
    {:else}<label>{tr("Movie download category")}<input bind:value={movieCategory} required maxlength="64" /></label>{/if}
    {#if implementation==='transmission'}
      <label>{label} {tr("imported category")}<input bind:value={txImported[domain]} maxlength="64" placeholder={tr("Optional, Transmission 4.0+")} /></label>
    {/if}
  {/if}
  {#if implementation==='qbittorrent'}
    <label>{label} {tr("imported category")}<input bind:value={qbit[domain].imported_category} maxlength="64" placeholder={tr("Optional")} /></label>
    <div class="paired">
      <label>{label} {tr("recent priority")}<select bind:value={qbit[domain].recent_priority}><option value={0}>{tr("Normal")}</option><option value={1}>{tr("First")}</option></select></label>
      <label>{label} {tr("older priority")}<select bind:value={qbit[domain].older_priority}><option value={0}>{tr("Normal")}</option><option value={1}>{tr("First")}</option></select></label>
      <label>{label} {tr("initial state")}<select bind:value={qbit[domain].initial_state}><option value="started">{tr("Started")}</option><option value="stopped">{tr("Stopped")}</option><option value="forced">{tr("Forced")}</option></select></label>
      <label>{label} {tr("content layout")}<select bind:value={qbit[domain].content_layout}><option value="default">{tr("Client default")}</option><option value="original">{tr("Original")}</option><option value="subfolder">{tr("Subfolder")}</option></select></label>
    </div>
    <label class="check"><input type="checkbox" bind:checked={qbit[domain].sequential_order}/>{label} {tr("download sequentially")}</label>
    <label class="check"><input type="checkbox" bind:checked={qbit[domain].first_last_first}/>{label} {tr("prioritize first and last pieces")}</label>
    {#if domain==='tv'}
      <label class="check"><input type="checkbox" bind:checked={qbit.tv.add_tags}/>{tr("TV add series tags")}</label>
      <label class="check"><input type="checkbox" bind:checked={qbit.tv.use_inactive_seeding_time}/>{tr("TV use inactive seeding time")}</label>
    {/if}
  {:else if hasQueueOptions}
    {#if implementation==='deluge'||implementation==='rtorrent'||implementation==='utorrent'||implementation==='flood'}
      <label>{label} {tr("imported")} {implementation==='flood'?'tag':'label'}<input bind:value={labelOptions[domain].imported} maxlength="64" placeholder={tr("Optional")}/></label>
    {/if}
    {#if implementation==='deluge'||implementation==='rtorrent'}
      <label>{label} {tr("download directory")}<input bind:value={labelOptions[domain].directory} maxlength="1024" placeholder={tr("Client default")}/></label>
    {/if}
    {#if implementation==='deluge'||implementation==='utorrent'}
      <label>{label} {tr("completed directory")}<input bind:value={labelOptions[domain].completed} maxlength="1024" placeholder={tr("Optional absolute path")}/></label>
      <p>{implementation==='deluge'?tr('Deluge moves files here on completion.'):tr('Expected location only. Set an imported label first. uTorrent must already move files here.')}</p>
    {/if}
    {#if implementation==='deluge'}
      <label>{label} {tr("seed ratio (%)")}<input type="number" min="1" max="100000" step="1" bind:value={labelOptions[domain].ratio} placeholder={tr("Client default")}/></label>
    {/if}
    {#if !noPriority}
      <div class="paired">
        <label>{label} {tr("recent priority")}<select bind:value={torrentPriority[domain].recent}>{#each queuePriorities as option(option.value)}<option value={option.value}>{option.label}</option>{/each}</select></label>
        <label>{label} {tr("older priority")}<select bind:value={torrentPriority[domain].older}>{#each queuePriorities as option(option.value)}<option value={option.value}>{option.label}</option>{/each}</select></label>
      </div>
    {:else if torrentPriority[domain].recent==='first'||torrentPriority[domain].older==='first'}
      <p role="alert">{tr("The saved")} {label} {tr("priority asks this client to queue downloads first. That option is unsupported.")}</p>
      <button type="button" onclick={()=>{torrentPriority[domain]={recent:'last',older:'last'};changed();}}>{tr("Use")} {label} {tr("client queue order")}</button>
    {/if}
    {#if implementation==='utorrent'}
      <label>{label} {tr("initial state")}<select bind:value={labelOptions[domain].initial}>
        <option value="started">{tr("Started")}</option><option value="stopped">{tr("Stopped")}</option>
        <option value="forced">{tr("Forced")}</option><option value="paused">{tr("Paused")}</option>
      </select></label>
    {:else if implementation==='flood'&&domain==='tv'}
      <label class="check"><input type="checkbox" checked={!addPaused.tv} onchange={event=>addPaused.tv=!event.currentTarget.checked}/>{tr("TV start on add")}</label>
    {:else}
      <label class="check"><input type="checkbox" bind:checked={addPaused[domain]} />{label} {tr("add paused")}</label>
    {/if}
  {:else if isNzbget}
    <div class="paired">
      <label>{label} {tr("recent priority")}<select bind:value={nzbgetPriority[domain].recent}>{#each nzbgetPriorities as option(option.value)}<option value={option.value}>{option.label}</option>{/each}</select></label>
      <label>{label} {tr("older priority")}<select bind:value={nzbgetPriority[domain].older}>{#each nzbgetPriorities as option(option.value)}<option value={option.value}>{option.label}</option>{/each}</select></label>
    </div>
    <label class="check"><input type="checkbox" bind:checked={addPaused[domain]} />{label} {tr("add paused")}</label>
  {:else if implementation==='sabnzbd'||implementation==='nzbvortex'}
    {@const priorities=usenetPriorities.filter(p=>implementation!=='nzbvortex'||['low','normal','high','default'].includes(p.value))}
    <div class="paired">
      <label>{label} {tr("recent priority")}<select bind:value={usenetPriority[domain].recent}>{#each priorities as option(option.value)}<option value={option.value}>{option.label}</option>{/each}</select></label>
      <label>{label} {tr("older priority")}<select bind:value={usenetPriority[domain].older}>{#each priorities as option(option.value)}<option value={option.value}>{option.label}</option>{/each}</select></label>
    </div>
  {/if}
  {#if isNzbget||implementation==='sabnzbd'}
    <label class="check"><input type="checkbox" bind:checked={uploadNzb[domain]}/>{label} {tr("upload NZB file")}</label>
  {/if}
  <label>{label} client eligibility tags
    <select multiple disabled={tagLoading||tagsStale||!tagLoaded} bind:value={() => domain==='tv'?tvTags:movieTags, (values:number[])=>{if(domain==='tv')tvTags=values;else movieTags=values;}}>
      {#each clientTags[domain] as tag(tag.id)}<option value={tag.id}>{tag.label}</option>{/each}
      {#each (domain==='tv'?tvTags:movieTags).filter(id=>!clientTags[domain].some(tag=>tag.id===id)) as id(id)}<option value={id}>{tr("Unavailable tag")} {id}</option>{/each}
    </select>
  </label>
{/snippet}

<section aria-labelledby="providers-heading">
  {#if uncertain&&pendingCreation}<p role="alert">Creation outcome unknown. Browse saved providers and explicitly adopt a matching configuration. Matching records are shown separately by ID; none is assumed to be this request’s result. A new creation will not be sent while unresolved.</p>{/if}
  {#if relatedWrite!=='idle'}<p role="alert">{tr("Related download settings or tags have a pending or unknown write. Resolve it before changing providers.")}</p>{/if}
  <div class="heading"><div><h1 id="providers-heading">{modeHeading}</h1><p>{modeDescription}</p></div><button class="primary" disabled={locked || loading || !visibleTemplates.length} onclick={async () => {if(!await discard())return;++selectionVersion; const preferred=mode==='download-clients'?'qbittorrent':'torznab'; implementation = visibleTemplates.find(t=>t.implementation===preferred)?.implementation??visibleTemplates[0].implementation; fill(null);}}>{newButtonLabel}</button></div>
  {#if mode==='all'}
    <p class="compat-banner" role="note">{tr('Indexers and download clients now have dedicated settings pages:')} <a href={hashFor('indexers')}>{tr('Indexers')}</a> · <a href={hashFor('download-clients')}>{tr('Download clients')}</a>.</p>
  {/if}
  {#if schemaError}<p class="error" role="alert">{tr("Provider types unavailable:")} {schemaError}</p><button disabled={schemaLoading||busy} onclick={loadSchema}>{tr("Retry provider types")}</button>{/if}
  {#if error}<p class="error" role="alert">{tr(error)}</p>{/if}{#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if mode==='indexers' || mode==='all'}
    <IndexerOptionsPanel locked={providerLocked||mappingWrite!=='idle'||cdhWrite!=='idle'} onwrite={state=>optionsWrite=state}/>
  {/if}
  {#if mode==='download-clients' || mode==='all'}
    {#if mode==='download-clients'}<CompletedDownloadHandlingPanel locked={busy||uncertain||relatedWrite!=='idle'||batchWrite!=='idle'||mappingWrite!=='idle'||optionsWrite!=='idle'} onwrite={state=>cdhWrite=state}/>{/if}
    <RemotePathMappings locked={providerLocked||optionsWrite!=='idle'||cdhWrite!=='idle'} onwrite={state=>mappingWrite=state}/>
    <ClientBatchActions items={visibleItems} {tagVersions} onwrite={state=>batchWrite=state} onrefresh={refreshAfterBatch}
      locked={busy||loading||uncertain||dirty||conflict||confirmingDelete||relatedWrite!=='idle'||mappingWrite!=='idle'||optionsWrite!=='idle'||cdhWrite!=='idle'}/>
  {/if}
  <div class="providers-workspace">
    <aside aria-label={mode==='indexers'?tr('Saved indexers'):mode==='download-clients'?tr('Saved download clients'):tr('Saved providers')}>
      <button disabled={loading||busy||batchWrite!=='idle'} onclick={() => load(page?.offset??0,true)}>{mode==='indexers'?tr('Refresh indexers'):mode==='download-clients'?tr('Refresh download clients'):tr('Refresh providers')}</button>
      {#if loading}<p role="status">{tr("Loading providers…")}</p>{/if}
      {#if listError}<p role="alert" class="error">{listError}</p><button disabled={loading||busy} onclick={()=>load(requestedOffset,true)}>{tr("Retry providers")}</button>{/if}
      {#if page}
        <p>{page.total} {tr("configured")}</p>
        <ul>
          {#each visibleItems as provider (provider.id)}
            <li><button disabled={clientListLocked} aria-current={selected?.id === provider.id ? 'true' : undefined} onclick={() => select(provider.id)}>
              <strong>{provider.name}</strong>
              {#if uncertain&&pendingCreation}<small>ID {provider.id}{matchesPendingProvider(provider,pendingCreation)?' — matches pending configuration':''}</small>{/if}
              <span>{provider.settings.implementation} / {provider.settings.tv ? tr('TV') : ''}{provider.settings.tv && provider.settings.movies ? ' + ' : ''}{provider.settings.movies ? tr('Movies') : ''}</span>
              <span>{provider.enabled ? tr('Enabled') : tr('Disabled')} · {provider.test_status.replaceAll('_',' ')} {tr("· revision")} {provider.revision}</span>
            </button></li>
          {:else}<li>{mode==='indexers'?tr('No indexers yet. Add an indexer to begin.'):mode==='download-clients'?tr('No download clients yet. Add a download client to begin.'):tr('No providers yet. Add an indexer or download client to begin.')}</li>{/each}
        </ul>
        {#if page.total>page.limit}
          <div class="pagination">
            <button disabled={busy||loading||batchWrite!=='idle'||page.offset===0} onclick={()=>load(Math.max(0,page!.offset-page!.limit))}>{tr("Previous providers")}</button>
            <button disabled={busy||loading||batchWrite!=='idle'||page.offset+page.limit>=page.total} onclick={()=>load(page!.offset+page!.limit)}>{tr("Next providers")}</button>
          </div>
        {/if}
      {/if}
    </aside>
    <article aria-label={tr("Provider editor")}>
      {#if busy}<p role="status">{tr("Working on provider…")}</p>{/if}
      {#if editing}
        <h2>{selected ? selected.name : tr('New provider')}</h2>
        {#if selected}
          <p>{tr("Saved status:")} {selected.enabled?tr('Enabled'):tr('Disabled')}.</p>
          <p>{tr("Saved revision")} {selected.revision}. Credentials: {selected.has_credentials ? 'stored (write-only)' : 'none stored'}.</p>
          <p>{tr("Saved test:")} {selected.test_status.replaceAll('_',' ')}{selected.last_test ? ` at ${formatSeconds(selected.last_test.tested_at)} (revision ${selected.last_test.revision})` : ''}{selected.last_test?.error_code ? `: ${selected.last_test.error_code}` : ''}.</p>
          <dl aria-label={tr("Saved eligibility")}>
            <dt>{tr("TV")}</dt><dd>{scopeSummary(selected,'tv')}</dd>
            <dt>{tr("Movies")}</dt><dd>{scopeSummary(selected,'movies')}</dd>
          </dl>
          <div class="actions">
            <button disabled={clientListLocked} onclick={()=>select(selected!.id)}>{tr("Reload saved provider")}</button>
            {#if selected.enabled&&implementation!=='torrentrss'}
              <button disabled={checkingBackoff||busy||conflict} onclick={checkBackoff}>{tr("Check domain backoff")}</button>
            {/if}
          </div>
          {#if checkingBackoff}<p role="status">{tr("Reading health checks…")}</p>{/if}
          {#if backoff.length}
            <div role="status"><p>{tr("Last")} <a href={hashFor('health')}>{tr("Health")}</a> {tr("checks for all")} {isClient?'clients':'indexers'} {tr("in each domain:")}</p>
              {#each backoff as summary(summary)}<p>{summary}</p>{/each}
            </div>
          {/if}
        {:else}<p>{tr("New provider: disabled until saved and enabled.")}</p>{/if}
        {#if selected&&!template}
          <p>{schemaLoading?tr('Loading provider type…'):tr('No editor available for this saved type.')}</p>
        {:else}
        <!-- Clear stale observations on input, before blur can move Save between pointerdown and click. -->
        <form onsubmit={submit} oninput={changed} onchange={changed}>
          <fieldset disabled={locked || loading || conflict}><legend>{tr("Connection")}</legend>
            <label>{tr("Provider type")}<select value={implementation} disabled={!!selected} onchange={event=>{implementation=event.currentTarget.value as ProviderImplementation;changeImplementation();}}>
              {#each (selected ? templates : visibleTemplates) as item(item.implementation)}
                <option value={item.implementation}>{isTrackerImplementation(item.implementation)?TRACKERS[item.implementation].label:labels[item.implementation]}</option>
              {/each}
            </select></label>
            <label>{tr("Name")}<input bind:value={name} required maxlength="128" /></label>{#if isBlackhole}
              <label>{implementation==='pneumatic'?tr('NZB folder'):tr('Handoff folder')}<input bind:value={endpoint} required maxlength="2048" placeholder="/downloads/requests" /></label>
              <PathPicker label={tr('Browse handoff folders')} path={endpoint} choose={value=>{endpoint=value;changed();}} />
              <label>{implementation==='pneumatic'?tr('Kodi STRM folder'):tr('Watch folder')}<input bind:value={watchFolder} required maxlength="2048" placeholder="/downloads/complete" /></label>
              <PathPicker label={tr('Browse watch folders')} path={watchFolder} choose={value=>{watchFolder=value;changed();}} />
              {#if implementation==='torrentblackhole'}<label class="check"><input type="checkbox" bind:checked={saveMagnets}/>{tr("Save magnet links as .magnet files")}</label>{/if}
              {#if implementation==='pneumatic'}<p>{tr("Each category uses its own subfolder in both folders. Saving creates the missing ones; both folders must already exist. Kodi and Pneumatic must see the same absolute NZB paths. Each accepted release creates a paired NZB and STRM file.")}</p>{:else}<p>{tr("Each category uses its own subfolder, for example")} {(endpoint||'/downloads/requests').replace(/\/+$/,'')}/tv. Saving creates the missing ones; both folders must already exist. Use the same service account for both applications. Keep category folders and downloaded files writable only by their owner. The client reads completed files without deleting them.</p>{/if}
            {:else if isTransmission}<label>{tr("Host")}<input bind:value={txHost} required maxlength="253" autocomplete="off" placeholder={tr("transmission.example")} /></label><label>{tr("Port")}<input type="number" bind:value={txPort} required min="1" max="65535" step="1" /></label><label class="check"><input type="checkbox" bind:checked={txSsl} />{tr("Use SSL")}</label><label>{tr("URL base")}<input bind:value={txUrlBase} maxlength="512" placeholder="/transmission" /></label><p>{txEndpoint ? `RPC URL: ${transmissionRpcUrl(txEndpoint)}` : tr('Enter a host, port and URL base to form the RPC URL.')}</p>{:else}<label>{tr("Endpoint")}<input type="url" bind:value={endpoint} required maxlength="2048" placeholder={tracker ? tracker.hint : implementation === 'sabnzbd' ? 'http://sabnzbd.example:8080/sabnzbd' : implementation === 'nzbget' ? 'http://nzbget.example:6789' : implementation === 'deluge' ? 'http://deluge.example:8112' : implementation === 'rtorrent' ? 'http://rtorrent.example/RPC2' : implementation === 'utorrent' ? 'http://utorrent.example:8080/gui' : implementation === 'aria2' ? 'http://aria2.example:6800/jsonrpc' : implementation === 'flood' ? 'http://flood.example:3000' : (implementation === 'downloadstation' || implementation === 'usenetdownloadstation') ? 'https://nas.example:5001' : implementation==='tribler'?'http://tribler.example:20100':implementation==='hadouken'?'http://hadouken.example:7070':implementation==='rqbit'?'http://rqbit.example:3030' : implementation === 'qbittorrent' ? 'http://qbittorrent.example:8080' : 'https://indexer.example/api'} /></label>{/if}
            {#if implementation==='freebox'}
              <p>{tr("Use the full HTTPS API root and an authorized Freebox app ID and token with download access. Each category is a folder under the default download directory. Use lowercase letters and hyphens, optionally starting with a dot.")}</p>
              <label>{tr("Freebox destination directory")}<input bind:value={freeboxDirectory} maxlength="1024" placeholder="/disk/series" /></label>
              <p>{tr("Leave blank for category folders. An explicit destination replaces the category and is limited to one scope. Pausing and queue priority apply immediately after adding a task.")}</p>
            {/if}
            {#if implementation==='rqbit'}<label>{tr("Download root (optional)")}<input bind:value={rqRoot} maxlength="1024" placeholder="/downloads" /></label><p>Optional absolute path on the RQBit host. Leave blank to use RQBit's default download root; each torrent still goes into a separate folder under its category.</p>{/if}
            {#if implementation === 'nzbvortex'}<p>{tr("Use the HTTPS base URL, for example https://vortex.example:4321. API level 2.3 or later is required.")}</p>{/if}
            {#if implementation==='tribler'}<p>{tr("Tribler serves TV downloads (magnets and .torrent files). Use the base URL without /api and provide an API key. Choose a dedicated directory or leave it empty to use a category subfolder under the default download directory.")}</p>
            <label>{tr("TV directory override")}<input bind:value={triblerDirectory} maxlength="1024" placeholder="/downloads/series" /></label>
            <label>{tr("Anonymity hops")}<input type="number" min="0" max="2147483647" step="1" required bind:value={triblerHops} /></label>
            <label class="check"><input type="checkbox" bind:checked={triblerSafe} />{tr("Safe seeding")}</label>{/if}
            {#if implementation === 'sabnzbd'}<p>Include any URL base (for example /sabnzbd); the API path is added automatically.</p>{/if}{#if isNzbget}<p>{tr("Include any URL base; the JSON-RPC path /jsonrpc is added automatically.")}</p>{/if}{#if implementation === 'deluge'}<p>{tr("Use the Deluge Web UI address; the JSON-RPC path /json is added automatically. The Label plugin must be enabled.")}</p>{/if}{#if implementation === 'rtorrent'}<p>{tr("Use the full XML-RPC URL of the web server in front of rTorrent (for example /RPC2); nothing is appended.")}</p>{/if}{#if implementation === 'hadouken'}<p>{tr("Use the base URL of Hadouken 5.1 or later, without /api. A username and password are required.")}</p>{/if}{#if implementation === 'downloadstation'}<p>{tr("Use the DSM address (for example https://nas.example:5001); the /webapi paths are added automatically. Each torrent downloads into the folder default/label/info-hash of Download Station's default destination.")}</p>{/if}{#if implementation === 'flood'}<p>Use the Flood base address (and URL base, if any); the /api paths are added automatically. Flood must be connected to its torrent client.</p>{/if}{#if implementation === 'aria2'}<p>{tr("Use the full aria2 JSON-RPC URL (for example /jsonrpc); nothing is appended. Each label becomes a subfolder of aria2's download directory.")}</p>{/if}{#if implementation === 'utorrent'}<p>{tr("Use the uTorrent Web UI address including /gui; the token and session cookie are handled automatically.")}</p>{/if}{#if tracker}<p>{tracker.note}</p>{/if}<p>{tr("Use an endpoint without credentials. Saving does not contact it; Test saved provider contacts every configured scope.")}</p>
            <label>{tr("Priority")}<input type="number" bind:value={priority} min="1" max="100" step="1" required /></label>
          </fieldset>
          <fieldset disabled={locked || loading || conflict}><legend>Media scopes</legend>
            {#if bindingError}<p class="error" role="alert">{bindingError}</p>{/if}
            <label class="check"><input type="checkbox" bind:checked={tv} disabled={implementation==='tribler'||(!!tracker&&!tracker.tv)} />{tr("TV scope")}</label>
            {#if tv}{#if tracker}<TrackerScopeFields label="TV" info={tracker} bind:draft={trk.tv} />{@render binding('tv',trk.tv)}
            {:else if isClient}{@render clientFields('tv')}
            {:else}
              <label>{tr("TV categories")}<input bind:value={tvCategories} placeholder="5000" /></label>
              <label>{tr("Anime categories")}<input bind:value={animeCategories} placeholder="5070" /></label>
              <label class="check"><input type="checkbox" bind:checked={tvOptions.enable_rss} />TV RSS</label>
              {#if tvOptions.enable_rss}<p>hrrdarr reads the feed once a download client can take its releases, every 15 minutes unless you change that under <a href={hashFor('rss')}>{tr("System → RSS")}</a>.</p>{/if}
              <label class="check"><input type="checkbox" bind:checked={tvOptions.enable_automatic_search} />{tr("TV automatic search")}</label>
              <label class="check"><input type="checkbox" bind:checked={tvOptions.enable_interactive_search} />{tr("TV interactive search")}</label>
              <label class="check"><input type="checkbox" bind:checked={standardAnime} />{tr("TV search anime by season and episode")}</label>
              {#if implementation==='torznab'}<label>{tr("TV minimum seeders")}<input type="number" min="0" max="1000000" step="1" bind:value={tvOptions.minimum_seeders} placeholder={tr("none")} /></label>{/if}
              {@render binding('tv',tvOptions)}{/if}{/if}
            <label class="check movie-scope"><input type="checkbox" bind:checked={movies} disabled={implementation==='tribler'||(!!tracker&&!tracker.movies)} />{tr("Movie scope")}</label>
            {#if movies}{#if tracker}<TrackerScopeFields label="Movie" info={tracker} bind:draft={trk.movies} />{@render binding('movies',trk.movies)}
            {:else if isClient}{@render clientFields('movies')}
            {:else}
              <label>{tr("Movie categories")}<input bind:value={movieCategories} required placeholder="2000" /></label>
              <label class="check"><input type="checkbox" bind:checked={movieOptions.enable_rss} />{tr("Movie RSS")}</label>
              {#if movieOptions.enable_rss}<p>hrrdarr reads the feed once a download client can take its releases, every 30 minutes unless you change that under <a href={hashFor('rss')}>{tr("System → RSS")}</a>.</p>{/if}
              <label class="check"><input type="checkbox" bind:checked={movieOptions.enable_automatic_search} />{tr("Movie automatic search")}</label>
              <label class="check"><input type="checkbox" bind:checked={movieOptions.enable_interactive_search} />{tr("Movie interactive search")}</label>
              <label class="check"><input type="checkbox" bind:checked={removeYear} />{tr("Remove the year from movie title searches")}</label>
              {#if implementation==='torznab'}<label>{tr("Movie minimum seeders")}<input type="number" min="0" max="1000000" step="1" bind:value={movieOptions.minimum_seeders} placeholder={tr("none")} /></label>{/if}
              {@render binding('movies',movieOptions)}{/if}{/if}
            {#if movies&&!isClient&&protocolOf(implementation)==='torrent'}
              <fieldset>
                <legend>{tr("Movie required flags")}</legend>
                <p>{tr("A release needs at least one selected flag. Leave all unchecked to accept any flags.")}</p>
                <div class="flag-options">
                  {#each MOVIE_FLAGS as [value,label] (value)}
                    <label class="check"><input type="checkbox" {value} bind:group={movieFlags} />{label}</label>
                  {/each}
                </div>
              </fieldset>
            {/if}
            {#if isClient}
              <button type="button" disabled={locked||tagLoading} onclick={loadClientTags}>{tr("Reload client tag choices")}</button>
              {#if tagLoading}<p role="status">{tr("Loading client tags…")}</p>{/if}
              {#if tagError}<p role="alert">{tagError}</p>{/if}
              {#if tagsStale&&tagLoaded}<p role="alert">{tr("Tag choices changed. Reload and review client tags.")}</p>{/if}
              <p>{tr("Default selection prefers clients whose eligibility tags match the series or movie. Untagged clients are used when no tagged client matches. Eligibility tags do not label remote downloads.")}</p>
              <ClientGuidance kind={implementation} />
            {:else if tracker}
              <p>{tr("Each media scope keeps its own RSS and search policy. Search flags default on only for trackers that have a search API.")}</p>
            {:else}
              <p>{tr("Enter the numeric category IDs advertised by your indexer, separated by commas. Use the client choices for each media type. A saved client binding is preserved even when unavailable; default selection requires that client to be eligible for this scope; an explicit client choice overrides the preference. Other search options are preserved.")}</p>
            {/if}
            <p>{tr("Disabling a scope removes its saved settings.")}</p>
          </fieldset>
          {#if !isBlackhole}<fieldset disabled={locked || loading || conflict}><legend>Credentials</legend>
            <label>{tr("Credential action")}<select bind:value={credentialAction} onchange={clearSecrets}><option value="preserve">{selected ? tr('Preserve stored credentials') : tr('No credentials')}</option><option value="replace">{tr("Replace entire credential bundle")}</option><option value="clear">{tr("Clear entire credential bundle")}</option></select></label>
            {#if credentialAction !== 'replace' && !selected?.has_credentials && requiresCredentials(implementation)}<p role="note">{tr("This client cannot be used without credentials.")}</p>{/if}
            {#if credentialAction !== 'preserve' && selected}<p class="credential-warning">{credentialAction === 'clear' ? tr('Clearing removes') : tr('Replacing discards')} {tr("the entire saved credential bundle, including any private TV/movie parameters not shown here.")}</p>{/if}
            {#if credentialAction==='replace'&&tracker}
              <TrackerSecretFields info={tracker} bind:secrets={trkSecrets} {tv} {movies}/>
            {:else if credentialAction==='replace'}
              {#if implementation==='transmission'||implementation==='vuze'}<p>{labels[implementation]} {tr("uses its RPC username and password (HTTP basic authentication).")}</p>{/if}
              {#if implementation==='deluge'}<p>{tr("Deluge asks only for its Web UI password; there is no username.")}</p>{/if}
              {#if implementation==='rtorrent'}<p>{tr("rTorrent itself has no authentication; use the HTTP basic username and password of the web server in front of it, or no credentials if it requires none.")}</p>{/if}
              {#if implementation==='downloadstation'||implementation==='usenetdownloadstation'}<p>{tr("Download Station uses a DSM account with permission for the Download Station application; accounts that require a second factor cannot be used. Both values are required.")}</p>{/if}
              {#if implementation==='flood'}<p>{tr("Flood uses its user name and password; leave credentials unset only if Flood runs with authentication disabled.")}</p>{/if}
              {#if implementation==='aria2'}<p>{tr("Aria2 uses its RPC secret (--rpc-secret) as an API key; leave credentials unset if no secret is configured.")}</p>{/if}
              {#if implementation==='utorrent'}<p>{tr("uTorrent uses its Web UI user name and password (HTTP basic authentication); both are required.")}</p>{/if}
              {#if isNzbget}<p>{tr("NZBGet uses its ControlUsername and ControlPassword (HTTP basic authentication). Leave credentials unset only if NZBGet requires none.")}</p>{/if}
              {#if implementation==='qbittorrent'||implementation==='sabnzbd'}
                <label>{tr("Credential type")}<select bind:value={credentialKind} onchange={clearSecrets}><option value="username_password">{tr("Username and password")}</option><option value="api_key">{tr("API key")}</option></select></label>
              {/if}
              {#if credentialKind==='username_password'}
                <label>{implementation==='freebox'?tr('App ID'):tr('Username')}<input bind:value={username} autocomplete="off" required maxlength="4096" /></label>
                <label>{implementation==='freebox'?tr('App token'):tr('Password')}<input type="password" bind:value={password} autocomplete="new-password" required maxlength="4096" /></label>
              {:else}<label>{implementation==='deluge'?'Web UI password':tr('API key')}<input type="password" bind:value={apiKey} autocomplete="new-password" required maxlength="4096" /></label>{/if}
            {/if}
          </fieldset>{/if}
          <p>{tr("Test draft checks the connection for each selected scope. It does not save settings or change the saved test result.")}</p>
          <div class="actions">
            <button value="draft" disabled={cannotSubmit||selected?.test_supported===false}>{tr("Test draft")}</button>
            <button aria-keyshortcuts={!selected?.enabled ? 'Control+s Meta+s' : undefined} value="disable" class:primary={!selected?.enabled} disabled={cannotSubmit||(!dirty&&!selected?.enabled)}>{tr("Save disabled")}</button>
            <button aria-keyshortcuts={selected?.enabled ? 'Control+s Meta+s' : undefined} value="enable" class:primary={selected?.enabled} disabled={cannotSubmit||(!dirty&&selected?.enabled)}>{tr("Save and enable")}</button>
          </div>
        </form>
        {/if}
        {#if selected}
          <div class="actions">
            <button disabled={locked || loading || dirty || conflict || !selected.test_supported} onclick={test}>{tr("Test saved provider")}</button>
            <button disabled={locked || loading || conflict} onclick={askDelete}>{tr("Delete provider")}</button>
          </div>
          {#if dirty}<p>{tr("Save or reload changes to test the saved revision.")}</p>{/if}
          {#if reportsFailures(selected)}
            <h3>Failed downloads</h3>
            <p>{protocolOf(selected.settings.implementation) === 'torrent' ? tr('When you mark a download failed in Activity,') : tr('When a download fails,')} hrrdarr blocks its title and searches the same indexer for another release, unless you turn that off here. The failed release is always excluded, and its episode or movie is free for other releases either way.</p>
            {#key selected.id + ':' + selected.revision}
              {#each domains as media}
                {#if selected.settings[media]}
                  <DownloadFailures provider={selected} {media} locked={locked || dirty || loading || conflict || confirmingDelete} onbusy={value => busy=value} />
                {/if}
              {/each}
            {/key}
          {/if}
        {/if}
        {#if confirmingDelete}<div class="delete-confirm"><p>{tr("Delete configuration for")} {selected?.name}{tr("? This removes both saved scopes and credentials. It does not delete media or remote downloads.")}</p>{#if waitingToDelete}<p>{waitingToDelete===1?'1 download is':`${waitingToDelete} downloads are`} {tr("waiting in this client. hrrdarr will not import")} {waitingToDelete===1?'it':'them'}, and can download {waitingToDelete===1?'its title':'the titles'} {tr("again.")}</p>{/if}<button disabled={locked||loading||conflict} onclick={remove}>{tr("Confirm delete configuration")}</button><button disabled={busy} onclick={() => confirmingDelete = false}>{tr("Cancel delete")}</button></div>{/if}
        {#if testResult}
          {@const result=testResult.result}
          <div role="status"><h3>{tr("Connection test result")}</h3>
            <p>{'source' in testResult?(testResult.source?`Tested draft based on revision ${testResult.source.revision}`:tr('Tested new draft')):`Tested revision ${testResult.revision}`}: {result.domains.map(domain => typeof domain === 'string' ? domain : `${domain.media_type} (${domain.parsed} items, ${domain.rejected} rejected${domain.below_minimum_seeders ? `, ${domain.below_minimum_seeders} below minimum seeders` : ''})`).join(', ')}.</p>
            {#each testResult.unresolved_folders as [domain, path]}
              <p role="alert">{domain==='tv'?tr('TV'):tr('Movies')}: {path ? `Cannot access the completed folder ${path}.` : tr('The client did not report a usable completed folder.')}
                {tr("Imports can block until the folder is accessible.")} <button type="button" onclick={showMappings}>{tr("Open remote path mappings")}</button></p>
            {/each}
            {#if 'grace_seconds' in result}{#if implementation==='pneumatic'}<p>{tr("Both NZB and STRM category folders are accessible.")}</p>{:else}<p>{tr("Category folders are accessible. Watch folders are read-only. Output grace period is")} {result.grace_seconds} {tr("seconds.")}</p>{/if}
            {:else if 'nzbvortex_version' in result}<p>NZBVortex {result.nzbvortex_version}, API {result.api_level}{tr(". The configured groups are available.")}</p>
            {:else if 'sabnzbd_version' in result}
              <p>SABnzbd {result.sabnzbd_version}{tr(". Configured categories exist with job folders and no sorting.")}</p>
              {#each result.warnings as warning(warning)}<p role="alert">{warning === 'develop_version' ? 'This is a development build of SABnzbd; its version cannot be compared.' : 'SABnzbd removes completed downloads from history; completed jobs may disappear before import.'}</p>{/each}
            {:else if 'nzbget_version' in result}
              <p>NZBGet {result.nzbget_version}{tr(". Configured categories exist and job lists are readable.")}</p>
              {#each result.warnings as warning(warning)}<p role="alert">{warning === 'testing_version' ? 'This is a testing build of NZBGet; its version cannot be compared.' : 'NZBGet keeps history for under two days; completed jobs may disappear before import.'}</p>{/each}
            {:else if 'transmission_version' in result}
              <p>{implementation === 'vuze' ? labels.vuze : labels.transmission} {result.transmission_version}; RPC {result.rpc_version}. {result.labels_supported ? 'Labels identify each domain’s category torrents.' : 'This version has no labels; category torrents are recognised by their download folder.'}</p>
              {#each result.warnings as warning(warning)}<p role="alert">{warning === 'labels_unsupported' ? tr('This client uses subfolders to isolate categories because labels are unavailable.') : 'A scope moves new torrents to the top of the queue, but the Transmission download queue is disabled.'}</p>{/each}
            {:else if 'client_version' in result}
              {#if implementation==='usenetdownloadstation'}
                <p>{tr("Download Station")} {result.client_version}{tr(". NZB task lists are readable for each configured category.")}</p>
              {:else if implementation==='rqbit'||implementation==='tribler'||implementation==='freebox'}
                <p>{labels[implementation]} {result.client_version}. Torrent lists are readable for each configured category folder.</p>
              {:else if isClientImplementation(implementation)}
                <p>{labels[implementation]} {result.client_version}. {implementation==='deluge'?tr('The Label plugin is enabled and torrent lists are readable for each configured label.'):'Torrent lists are readable for each configured label.'}</p>
              {/if}
            {:else if 'missing_categories' in result}
              <p>{tr("qBittorrent")} {result.application_version}; API {result.api_version}. Queueing {result.queueing_enabled ? 'enabled' : 'disabled'}.</p>
              <p>{result.missing_categories.length ? `Missing categories: ${result.missing_categories.join(', ')}. These were not created by this test.` : tr('Configured categories exist.')}</p>
            {:else if 'capabilities' in result}
              <p>{tr("Indexer capabilities and scoped feed probes passed.")}</p>
              <p>{tr("Advertised categories:")} {result.capabilities.categories.map(category=>category.id).join(', ')||'none'}.</p>
            {:else}<p>{tr("Feed fetched and parsed for every configured scope.")}</p>{/if}
            <p>{tr("This is a connection observation, not proof that downloads or imports work.")}</p>
          </div>
        {/if}
      {:else}<h2>{tr("Select a provider")}</h2><p>{tr("Choose a saved configuration to review its scopes and test results, or add a new provider.")}</p>{/if}
    </article>
  </div>
  {#if mode==='all'}
  <DownloadHandlingSettings
    {active}
    {providerVersion}
    {request}
    {onnavigate}
    relatedWrite={providerOwnWrite !== 'idle' ? providerOwnWrite : relatedWrite}
    onwrite={state => (cdhWrite = state)}
  />
  {/if}
</section>
<style>
  .compat-banner{padding:.65rem .9rem;border:1px solid var(--line, #cbd5de);border-left:4px solid var(--link, #245ba8);margin:.5rem 0 1rem}
  .providers-workspace{overflow-wrap:anywhere}
  .paired{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(14rem,100%),1fr));gap:.8rem}
  .movie-scope{padding-top:1rem;border-top:1px solid #cbd5de}
  .flag-options{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(12rem,100%),1fr));gap:.6rem 1rem}
  .providers-workspace aside,.providers-workspace form,.providers-workspace label,.providers-workspace select,.providers-workspace input{min-width:0}
  .providers-workspace form,fieldset{grid-template-columns:minmax(0,1fr)}
  .providers-workspace :global(textarea){max-width:100%}
  .pagination{flex-wrap:wrap}
  dl{grid-template-columns:auto minmax(0,1fr)}
  .heading{display:flex;justify-content:space-between;align-items:start;gap:1rem}.providers-workspace{display:grid;grid-template-columns:minmax(240px,320px) minmax(0,1fr);background:#fff;border:1px solid #cbd5de}aside{padding:1.25rem;border-right:1px solid #cbd5de}article{padding:1.5rem;min-width:0}ul{list-style:none;padding:0}li{border-bottom:1px solid #dce3e9}li button{width:100%;text-align:left;border:0;border-radius:0;padding:.8rem .4rem}li span{display:block;font-size:.85rem;color:var(--muted, #596b7b)}fieldset{display:grid;gap:.8rem;border:1px solid #cbd5de;padding:1rem;margin:0;min-width:0}legend{font-weight:700}.check{display:flex;align-items:center;gap:.6rem}.check input{width:auto}fieldset p{margin:0;font-size:.9rem}.pagination{display:flex;gap:.5rem;margin-top:1rem}.pagination button{font-size:.8rem}.credential-warning,.delete-confirm{border-left:3px solid #a12637;padding:.8rem;background:#fff0f2}.delete-confirm{margin-top:1rem}.delete-confirm button{margin-right:.5rem}@media(max-width:800px){.providers-workspace{grid-template-columns:1fr}aside{border-right:0;border-bottom:1px solid #cbd5de}article{padding:1rem}.heading{flex-wrap:wrap}}
</style>
