import type {DownloadScope,FeedScope,HealthSnapshot,IndexerParameter,MediaDomain,MovieIndexerScope,Provider,ProviderCredentials,ProviderImplementation,ProviderInput,RssSchedule,TorrentLabelScope,TorrentPlacement,TrackerScope,TransmissionScope,TvIndexerScope} from './api.generated';
export type PendingProvider = Omit<ProviderInput,'credentials'>;
const encoder=new TextEncoder();
// Compare structured public settings regardless of JSON object key order; arrays retain order.
function canonical(value:unknown):unknown {
  if(Array.isArray(value))return value.map(canonical);
  if(value && typeof value==='object')return Object.fromEntries(Object.entries(value).sort(([a],[b])=>a.localeCompare(b)).map(([key,item])=>[key,canonical(item)]));
  return value;
}
export function matchesPendingProvider(provider:Provider,pending:PendingProvider):boolean {
  return provider.name===pending.name && provider.enabled===pending.enabled && provider.priority===pending.priority && JSON.stringify(canonical(provider.settings))===JSON.stringify(canonical(pending.settings));
}

// Transfer protocol per implementation; mirrors the server's provider_implementations registry.
// The server remains authoritative: a mismatched grab or binding is rejected with protocol_mismatch.
export type TransferProtocol='torrent'|'usenet';
const protocols:Record<ProviderImplementation,TransferProtocol>={torrentblackhole:'torrent',usenetblackhole:'usenet',pneumatic:'usenet',torznab:'torrent',torrentrss:'torrent',qbittorrent:'torrent',transmission:'torrent',vuze:'torrent',deluge:'torrent',rtorrent:'torrent',utorrent:'torrent',aria2:'torrent',flood:'torrent',downloadstation:'torrent',rqbit:'torrent',freebox:'torrent',hadouken:'torrent',tribler:'torrent',newznab:'usenet',sabnzbd:'usenet',nzbvortex:'usenet',usenetdownloadstation:'usenet',nzbget:'usenet',fanzub:'usenet',nyaa:'torrent',iptorrents:'torrent',torrentleech:'torrent',broadcasthenet:'torrent',filelist:'torrent',hdbits:'torrent',passthepopcorn:'torrent',torrentpotato:'torrent'};
/** What to ask before a download client with waiting downloads is saved for another address or category. */
export function moveWarning(count:number,saved:Provider,next:PendingProvider):string|null {
  const place=(settings:object,domain:MediaDomain)=>{
    const scope=(settings as Record<string,unknown>)[domain] as {category?:unknown;label?:unknown;placement?:unknown}|null|undefined;
    return scope?JSON.stringify(canonical([scope.category,scope.label,scope.placement])):null;
  };
  // A folder client finds its downloads in the watch folder.
  const watched=(settings:object)=>(settings as {watch_folder?:string}).watch_folder;
  const endpoint=(settings:object)=>(settings as {endpoint?:string}).endpoint;
  const moved=endpoint(saved.settings)!==endpoint(next.settings);
  const recategorized=watched(saved.settings)!==watched(next.settings)||(['tv','movies'] as const).some(domain=>place(saved.settings,domain)!==null&&place(saved.settings,domain)!==place(next.settings,domain));
  if(!count||!moved&&!recategorized)return null;
  const waiting=count===1?'1 download is waiting in this client.':`${count} downloads are waiting in this client.`;
  return moved&&protocolOf(saved.settings.implementation)==='usenet'
    ? `${waiting} hrrdarr stops tracking them when the address changes, and will not import them. Save anyway?`
    : `${waiting} hrrdarr stops tracking the ones it cannot find with the new address or category, and will not import them. Save anyway?`;
}
export const protocolOf=(implementation:ProviderImplementation):TransferProtocol=>protocols[implementation];
// Clients whose API always signs in; mirrors the server's `requires_credentials`.
const SIGN_IN:ReadonlySet<ProviderImplementation>=new Set(['deluge','utorrent','downloadstation','usenetdownloadstation','freebox','hadouken','tribler','nzbvortex']);
export const requiresCredentials=(implementation:ProviderImplementation)=>SIGN_IN.has(implementation);
export type TrackerImplementation='nyaa'|'fanzub'|'iptorrents'|'torrentleech'|'broadcasthenet'|'filelist'|'hdbits'|'passthepopcorn'|'torrentpotato';
export type IndexerImplementation='torznab'|'newznab'|'torrentrss'|TrackerImplementation;
// Credential shape per tracker: nothing, a write-only feed bundle (cookie and query parameters), one API key,
// or an account pair (user name plus passkey / API key).
export type TrackerCredentialKind='none'|'feed'|'api_key'|'account';
export type TrackerInfo={label:string;tv:boolean;movies:boolean;searchable:boolean;filters?:'anime'|'filelist'|'hdbits'|'feed';numericParameterNames?:boolean;optionalUsername?:boolean;credential:TrackerCredentialKind;secretLabels:[string,string];hint:string;note:string};
export const FEED_INFO:TrackerInfo={label:'Torrent RSS',tv:true,movies:true,searchable:false,filters:'feed',credential:'feed',secretLabels:['',''],hint:'https://indexer.example/feed',note:'RSS only. Put private query parameters and cookies in Credentials, not in the feed URL.'};
// Mirrors the server's TrackerKind table; the server stays authoritative and rejects any mismatch.
export const TRACKERS:Record<TrackerImplementation,TrackerInfo>={
 nyaa:{label:'Nyaa',tv:true,movies:true,searchable:true,filters:'anime',credential:'feed',secretLabels:['',''],hint:'https://nyaa.si/',note:'RSS feed and text search. Optional feed parameters (for example c=1_2, f=0) override the defaults c=1_0 and f=1.'},
 fanzub:{label:'Fanzub (Usenet)',tv:true,movies:false,searchable:true,filters:'anime',credential:'feed',secretLabels:['',''],hint:'https://fanzub.com/rss',note:'Anime NZB feed and text search. TV only. Requires a Usenet download client.'},
 iptorrents:{label:'IPTorrents',tv:true,movies:true,searchable:false,numericParameterNames:true,credential:'feed',secretLabels:['',''],hint:'https://iptorrents.com/t.rss',note:'RSS only. Put the account id (u), passkey (tp) and category numbers from your generated feed URL into the write-only feed parameters, one name=value per line (a bare category number is name=).'},
 torrentleech:{label:'Torrentleech',tv:true,movies:false,searchable:false,credential:'api_key',secretLabels:['RSS key',''],hint:'https://rss.torrentleech.org',note:'RSS only. The RSS key is appended to the address as a path segment. TV only.'},
 broadcasthenet:{label:'BroadcastheNet',tv:true,movies:false,searchable:true,credential:'api_key',secretLabels:['API key',''],hint:'https://api.broadcasthe.net/',note:'JSON-RPC API with TVDB/TVRage/name search. TV only.'},
 filelist:{label:'FileList',tv:true,movies:true,searchable:true,filters:'filelist',credential:'account',secretLabels:['Username','Passkey'],hint:'https://filelist.io/api.php',note:'JSON API with IMDb or name search. Categories are FileList category ids.'},
 hdbits:{label:'HDBits',tv:true,movies:true,searchable:true,filters:'hdbits',credential:'account',secretLabels:['Username','Passkey'],hint:'https://hdbits.org/api/torrents',note:'JSON API with IMDb, TVDB or text search. HDBits category IDs include 1 for movies, 2 for TV and 3 for documentaries.'},
 passthepopcorn:{label:'PassThePopcorn',tv:false,movies:true,searchable:true,credential:'account',secretLabels:['API user','API key'],hint:'https://passthepopcorn.me/torrents.php',note:'JSON API with IMDb or title search. Movies only.'},
 torrentpotato:{label:'TorrentPotato',tv:false,movies:true,searchable:true,credential:'account',optionalUsername:true,secretLabels:['User (optional)','Passkey'],hint:'https://tracker.example/potato',note:'TorrentPotato JSON API. Movies only.'},
};
export const isTrackerImplementation=(implementation:ProviderImplementation):implementation is TrackerImplementation=>Object.hasOwn(TRACKERS,implementation);
export const isIndexerImplementation=(implementation:ProviderImplementation):implementation is IndexerImplementation=>implementation==='torznab'||implementation==='newznab'||implementation==='torrentrss'||isTrackerImplementation(implementation);
export const isClientImplementation=(implementation:ProviderImplementation):implementation is 'torrentblackhole'|'usenetblackhole'|'pneumatic'|'qbittorrent'|'sabnzbd'|'nzbvortex'|'usenetdownloadstation'|'nzbget'|'transmission'|'vuze'|'deluge'|'rtorrent'|'utorrent'|'aria2'|'flood'|'downloadstation'|'rqbit'|'freebox'|'hadouken'|'tribler'=>implementation==='torrentblackhole'||implementation==='usenetblackhole'||implementation==='pneumatic'||implementation==='qbittorrent'||implementation==='sabnzbd'||implementation==='nzbvortex'||implementation==='usenetdownloadstation'||implementation==='nzbget'||implementation==='transmission'||implementation==='vuze'||implementation==='deluge'||implementation==='rtorrent'||implementation==='utorrent'||implementation==='aria2'||implementation==='flood'||implementation==='downloadstation'||implementation==='rqbit'||implementation==='freebox'||implementation==='hadouken'||implementation==='tribler';
export const isIndexer=(provider:Provider)=>isIndexerImplementation(provider.settings.implementation);
export const isDownloadClient=(provider:Provider)=>isClientImplementation(provider.settings.implementation);
// Torrents fail only when the user says so. Of the Usenet clients only these two keep failure history.
export const reportsFailures=(provider:Provider)=>isDownloadClient(provider)&&(protocolOf(provider.settings.implementation)==='torrent'||['sabnzbd','nzbget'].includes(provider.settings.implementation));
// The operation policy every indexer kind shares.
export type IndexerScopeView={enable_rss?:boolean;enable_automatic_search?:boolean|null;enable_interactive_search?:boolean|null;download_client_id?:string|null};
export function indexerScope(provider:Provider|null,domain:MediaDomain):IndexerScopeView|null {
  if(!provider)return null;
  const settings=provider.settings;
  if(settings.implementation==='torznab'||settings.implementation==='newznab'){const scope=settings[domain];return scope;}
  if(settings.implementation==='torrentrss'){const scope=settings[domain];return scope?{enable_rss:scope.enable_rss??true,enable_automatic_search:false,enable_interactive_search:false,download_client_id:scope.download_client_id??null}:null;}
  if(isTrackerImplementation(settings.implementation)){
    const scope=(settings as {tv:TrackerScope|null;movies:TrackerScope|null})[domain];
    return scope?{enable_rss:scope.enable_rss??true,enable_automatic_search:scope.enable_automatic_search??false,enable_interactive_search:scope.enable_interactive_search??false,download_client_id:scope.download_client_id??null}:null;
  }
  return null;
}
export function eligibleInteractiveIndexer(provider:Provider,domain:MediaDomain):boolean {
  const scope=indexerScope(provider,domain);
  return provider.enabled&&isIndexer(provider)&&scope!==null&&scope.enable_interactive_search!==false;
}
export function indexerOptions(scope:TvIndexerScope|MovieIndexerScope|null|undefined) {
  return {enable_rss:scope?.enable_rss??true,enable_automatic_search:scope?.enable_automatic_search??true,enable_interactive_search:scope?.enable_interactive_search??true,download_client_id:scope?.download_client_id??null,
    ...(scope?.minimum_seeders==null?{}:{minimum_seeders:scope.minimum_seeders})};
}
// Only current movie flags are selectable. The file editor also recognizes retired AHD flags.
export const MOVIE_FLAGS = [
  [1,'Freeleech'],[2,'Halfleech'],[4,'Double upload'],[8,'PTP Golden'],[16,'PTP Approved'],
  [32,'Internal'],[128,'Scene'],[256,'75% download counted'],[512,'25% download counted'],[2048,'Nuked']
] as const;
// When an indexer (or its implementation) is given, the client must also speak its protocol.
export function eligibleDownloadClient(provider:Provider|null,domain:MediaDomain,indexer?:Provider|ProviderImplementation|null):provider is Provider {
  if(!provider || !provider.enabled || !isDownloadClient(provider) || provider.settings[domain]===null)return false;
  const indexerImplementation=typeof indexer==='string'?indexer:indexer?.settings.implementation;
  return !indexerImplementation || protocolOf(indexerImplementation)===protocolOf(provider.settings.implementation);
}
// Without an explicit client, the server uses only the one the indexer is bound to, if any.
const defaultClient=(client:Provider,domain:MediaDomain,indexer:Provider)=>
  eligibleDownloadClient(client,domain,indexer)&&[null,undefined,client.id].includes(indexerScope(indexer,domain)?.download_client_id);
/** What a library still lacks before new releases can download by themselves; null when nothing. */
export function missingForDownloads(providers:readonly Provider[],domain:MediaDomain):string|null {
  const indexers=providers.filter(item=>item.enabled&&isIndexer(item)&&indexerScope(item,domain)?.enable_rss!==false&&!!indexerScope(item,domain));
  const clients=providers.filter(item=>eligibleDownloadClient(item,domain));
  if(!indexers.length)return clients.length?'an indexer':'a download client and an indexer';
  if(indexers.some(indexer=>clients.some(client=>defaultClient(client,domain,indexer))))return null;
  if(indexers.some(indexer=>clients.some(client=>eligibleDownloadClient(client,domain,indexer))))return 'the download client chosen for your indexer enabled';
  const needed=new Set(indexers.map(indexer=>protocolOf(indexer.settings.implementation)==='usenet'?'Usenet':'torrent'));
  return `a ${[...needed].join(' or ')} download client`;
}
/** Whether an enabled schedule checks this library's current indexers for a client that can take the result. */
export function checksReleases(providers:readonly Provider[],schedules:readonly RssSchedule[],domain:MediaDomain):boolean {
  return schedules.some(({enabled,target})=>{
    const indexer=providers.find(item=>item.id===target.indexer_id);
    if(!enabled||target.media_type!==domain||!indexer?.enabled||indexer.revision!==target.indexer_revision||!indexerScope(indexer,domain)||indexerScope(indexer,domain)?.enable_rss===false)return false;
    return providers.some(client=>target.client_id===null?defaultClient(client,domain,indexer):client.id===target.client_id&&client.revision===target.client_revision&&eligibleDownloadClient(client,domain,indexer));
  });
}
// A saved preference is a configuration fact, even if the client is no longer eligible.
// An unsaved choice that has gone stale must not replace it.
export function clientBinding(chosen:string|null,saved:string|null,clients:readonly Provider[],domain:MediaDomain,indexer:ProviderImplementation):string|null {
  if(!chosen||chosen===saved)return chosen;
  const client=clients.find(item=>item.id===chosen);
  return eligibleDownloadClient(client??null,domain,indexer)?chosen:saved;
}

export function scopeSummary(provider:Provider,domain:MediaDomain):string {
  const scope=provider.settings[domain];
  if(!scope)return 'Not configured';
  const policy=indexerScope(provider,domain);
  const parts:string[]=[];
  if(!provider.enabled)parts.push('Disabled');
  else if(policy){
    const operations=[];
    if(policy.enable_rss!==false)operations.push('RSS');
    if(policy.enable_automatic_search!==false)operations.push('automatic search');
    if(policy.enable_interactive_search!==false)operations.push('interactive search');
    parts.push(operations.join(', ')||'No operations enabled');
  }else parts.push('Downloads');
  if('category' in scope)parts.push(`Category: ${scope.category}`);
  if('placement' in scope)parts.push(scope.placement.strategy==='category'?`Category: ${scope.placement.category}`:`Directory: ${scope.placement.directory}`);
  if('imported_category' in scope&&scope.imported_category)parts.push(`After import: ${scope.imported_category}`);
  if('upload_nzb' in scope&&scope.upload_nzb)parts.push('NZB file upload');
  if('categories' in scope&&scope.categories?.length)parts.push(`Categories: ${scope.categories.join(', ')}`);
  if('anime_categories' in scope&&scope.anime_categories?.length)parts.push(`Anime: ${scope.anime_categories.join(', ')}`);
  if('anime_standard_format_search' in scope&&scope.anime_standard_format_search)parts.push('Anime by season and episode');
  if('allow_zero_size' in scope&&scope.allow_zero_size)parts.push('Zero size allowed');
  if('required_flags' in scope&&scope.required_flags?.length)parts.push(`Requires any of: ${scope.required_flags.map(id=>MOVIE_FLAGS.find(([value])=>value===id)?.[1]??id).join(', ')}`);
  if('minimum_seeders' in scope&&scope.minimum_seeders!=null)parts.push(`Minimum seeders: ${scope.minimum_seeders}`);
  if(policy)parts.push(policy.download_client_id?`Bound client: ${policy.download_client_id}`:`Default ${protocolOf(provider.settings.implementation)} client`);
  return parts.join(' · ');
}

// Health exposes counts for a domain, not the identity of individual providers in backoff.
export function backoffSummary(snapshot:HealthSnapshot,domain:MediaDomain,client:boolean):string {
  const keys=client?['download_client_backoff']:['indexer_status','indexer_failures'];
  const messages=keys.map(key=>{
    const matches=({identity}:HealthSnapshot['checks'][number]|HealthSnapshot['issues'][number])=>identity.scope===domain&&identity.check_key===key;
    if(snapshot.checks.find(matches)?.evaluation!=='current')return 'Health check not current. Run the domain checks in Health.';
    return snapshot.issues.find(matches)?.message;
  });
  return [...new Set(messages.filter(Boolean))].join(' ')||'No backoff reported.';
}

/** Keep provider records from every loaded page so selections survive pagination. */
export function mergeProviderPages(seen: readonly Provider[], page: readonly Provider[]): Provider[] {
  const byId = new Map(seen.map((provider) => [provider.id, provider]));
  for (const provider of page) byId.set(provider.id, provider);
  return [...byId.values()];
}
const clientAttemptLabels:Record<string,string>={selected:'Client selected',prepared:'Ready to send',dispatching:'Sending',definitely_not_submitted:'Not submitted',observed:'Confirmed in client',unknown:'Outcome uncertain'};
export const clientAttemptLabel=(state:string)=>clientAttemptLabels[state]??state;

// Transmission's saved endpoint is one URL: scheme (SSL), host, port and URL base. The editor shows
// those parts separately; the server validates the composed URL and appends the RPC path `/rpc`.
export type TransmissionAddress={host:string;port:number;useSsl:boolean;urlBase:string};
export const TRANSMISSION_DEFAULT_PORT=9091;
export const TRANSMISSION_DEFAULT_URL_BASE='/transmission';
const MAX_PORT=65535;
const hostPattern=/^(?:\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9](?:[A-Za-z0-9.-]{0,251}[A-Za-z0-9])?)$/;
/** Canonical URL base: empty, or `/segment(/segment)*` without dot segments, query or fragment. */
export function normalizeUrlBase(value:string):string|null{
  const trimmed=value.trim().replace(/\/+$/,'');
  if(!trimmed)return '';
  const path=trimmed.startsWith('/')?trimmed:`/${trimmed}`;
  const parts=path.slice(1).split('/');
  if(parts.some(part=>!part||part==='.'||part==='..'||!/^[A-Za-z0-9._~!$&'()*+,;=:@%-]+$/.test(part)))return null;
  return path;
}
export function transmissionEndpoint(address:TransmissionAddress):string|null{
  const host=address.host.trim(),base=normalizeUrlBase(address.urlBase);
  if(!hostPattern.test(host)||!Number.isInteger(address.port)||address.port<1||address.port>MAX_PORT||base===null)return null;
  return `${address.useSsl?'https':'http'}://${host}:${address.port}${base}`;
}
export function parseTransmissionEndpoint(endpoint:string):TransmissionAddress|null{
  let url:URL;
  try{url=new URL(endpoint);}catch{return null;}
  if((url.protocol!=='http:'&&url.protocol!=='https:')||url.username||url.password||url.search||url.hash||!url.hostname)return null;
  const useSsl=url.protocol==='https:';
  // The saved pathname is already encoded; decoding breaks spaces and malformed escapes on reopen.
  const base=normalizeUrlBase(url.pathname);
  if(base===null)return null;
  return {host:url.hostname,port:url.port?Number(url.port):useSsl?443:80,useSsl,urlBase:base};
}
export const transmissionRpcUrl=(endpoint:string)=>`${endpoint.replace(/\/+$/,'')}/rpc`;
// Mirrors the server's placement rules so the editor can explain a rejection before sending.
export const validTransmissionCategory=(value:string)=>/^[A-Za-z0-9._-]{1,64}$/.test(value)&&value!=='.'&&value!=='..';
export function validTransmissionDirectory(value:string):boolean{
  const drive=/^[A-Za-z]:[\\/]/.test(value);
  if(encoder.encode(value).length>1024||!(drive||value.startsWith('/'))||/[\u0000-\u001f\u007f-\u009f]/.test(value))return false;
  const rest=value.slice(drive?3:1);
  return rest.length>0&&!rest.includes(':')&&rest.split(/[\\/]/).every(part=>part&&part!=='.'&&part!=='..');
}
const segments=(path:string)=>path.toLowerCase().split(/[\\/]/).filter(Boolean);
function nests(a:string,b:string){const x=segments(a),y=segments(b);return x.length>=y.length&&y.every((part,i)=>x[i]===part);}
export function transmissionPlacementProblem(placement:TorrentPlacement):string|null{
  return placement.strategy==='category'
    ? (validTransmissionCategory(placement.category)?null:'Categories use letters, digits, dot, dash or underscore (at most 64), without slashes.')
    : (validTransmissionDirectory(placement.directory)?null:'Download directories must be absolute paths on the Transmission host, without a trailing slash or dot segments.');
}
export function transmissionPlacementConflict(tv:TorrentPlacement,movies:TorrentPlacement):string|null{
  if(tv.strategy==='category'&&movies.strategy==='category'&&tv.category.toLowerCase()===movies.category.toLowerCase())return 'TV and movie categories must differ so each domain only sees its own torrents.';
  if(tv.strategy==='directory'&&movies.strategy==='directory'&&(nests(tv.directory,movies.directory)||nests(movies.directory,tv.directory)))return 'TV and movie download directories must not be the same or nested.';
  return null;
}

type QbitDraft=Omit<Required<DownloadScope>,'category'|'tags'|'imported_category'>&{imported_category:string};
export function qbitDraft(scope?:Omit<DownloadScope,'category'>|null):QbitDraft{
  return {
    imported_category:scope?.imported_category??'',
    recent_priority:scope?.recent_priority??0,older_priority:scope?.older_priority??0,
    initial_state:scope?.initial_state??'started',content_layout:scope?.content_layout??'default',
    sequential_order:scope?.sequential_order??false,first_last_first:scope?.first_last_first??false,
    add_tags:scope?.add_tags??false,use_inactive_seeding_time:scope?.use_inactive_seeding_time??false,
  };
}

export type LabelDraft={imported:string;directory:string;completed:string;ratio:number|undefined;initial:string;extraTags:string[];extraImportedTags:string[];additionalTags:number[]};
export function labelDraft(scope?:TorrentLabelScope|null):LabelDraft{
  return {
    imported:scope?.imported_category??'',directory:scope?.directory??'',completed:scope?.completed_directory??'',
    ratio:scope?.seed_ratio_percent,initial:scope?.utorrent_initial_state??(scope?.add_paused?'stopped':'started'),
    extraTags:scope?.extra_tags?[...scope.extra_tags]:[],
    extraImportedTags:scope?.extra_imported_tags?[...scope.extra_imported_tags]:[],
    additionalTags:scope?.additional_tags?[...scope.additional_tags]:[],
  };
}

function validStationDirectory(value:string):boolean{
  if(!value||encoder.encode(value).length>1024||/[\u0000-\u001f\u007f-\u009f]/.test(value))return false;
  const trimmed=value.startsWith('/')?value.slice(1):value;
  return trimmed.length>0&&trimmed.split('/').every(part=>part&&part.trim()===part&&part!=='.'&&part!=='..'&&!/[\\:*?"<>|]/.test(part));
}

export function labelScope(kind:ProviderImplementation,draft:LabelDraft,base:TorrentLabelScope):{scope:TorrentLabelScope}|{problem:string}{
  const imported=draft.imported.trim(),{directory,completed,ratio,initial}=draft;
  if((['aria2','downloadstation','rqbit','tribler','utorrent'].includes(kind)&&['.','..'].includes(base.category))||
     (kind==='utorrent'&&['.','..'].includes(imported)))
    return {problem:'A download folder cannot be a dot segment. Choose a distinct folder name.'};
  if(kind!=='rtorrent'&&([base.recent_priority,base.older_priority].includes('very_low')||[base.recent_priority,base.older_priority].includes('low')))
    return {problem:'Only rTorrent supports very low and low priorities.'};
  if((kind==='flood'||kind==='downloadstation')&&(base.recent_priority==='first'||base.older_priority==='first'))
    return {problem:'This client cannot move new downloads to the front. Use client queue order.'};
  if(imported&&(!['deluge','rtorrent','utorrent','flood'].includes(kind)||!/^[a-z0-9._-]{1,64}$/.test(imported)))
    return {problem:'Use an imported label of up to 64 lowercase letters, digits, dots, underscores or hyphens.'};
  if(directory&&kind==='rtorrent'&&(!/^\/[A-Za-z0-9._/-]+$/.test(directory)||!validTransmissionDirectory(directory)))
    return {problem:'Use an absolute rTorrent directory with only letters, digits, slashes, dots, underscores or hyphens. Avoid dot segments and trailing slashes.'};
  if(directory&&kind==='downloadstation'&&!validStationDirectory(directory))
    return {problem:'Use a Synology shared folder path without empty or relative segments.'};
  if(directory&&kind!=='downloadstation'&&(!['deluge','rtorrent','flood','aria2'].includes(kind)||!validTransmissionDirectory(directory)))
    return {problem:'Use an absolute download directory without dot segments or a trailing slash.'};
  if(completed&&(!['deluge','utorrent'].includes(kind)||!validTransmissionDirectory(completed)))
    return {problem:'Use an absolute completed directory without dot segments or a trailing slash.'};
  if(completed&&kind==='utorrent'&&!imported)return {problem:'A completed directory requires an imported label.'};
  if(ratio!=null&&(kind!=='deluge'||!Number.isInteger(ratio)||ratio<1||ratio>100000))
    return {problem:'Enter a whole seed ratio percentage between 1 and 100,000.'};
  const scope:TorrentLabelScope={...base};
  if(imported)scope.imported_category=imported;
  if(directory)scope.directory=directory;
  if(completed)scope.completed_directory=completed;
  if(ratio!=null)scope.seed_ratio_percent=ratio;
  if(kind==='flood'){
    if(draft.extraTags?.length)scope.extra_tags=[...draft.extraTags];
    if(imported&&draft.extraImportedTags?.length)scope.extra_imported_tags=[...draft.extraImportedTags];
    if(draft.additionalTags?.length)scope.additional_tags=[...draft.additionalTags];
  }
  if(kind==='utorrent'){
    if(!['started','stopped','forced','paused'].includes(initial))return {problem:'Choose a uTorrent initial state.'};
    scope.add_paused=initial==='stopped'||initial==='paused';
    if(initial==='forced'||initial==='paused')scope.utorrent_initial_state=initial;
  }
  return {scope};
}

// Compare only scopes being submitted. A hidden directory/category draft must not claim a namespace.
type TorrentScope=DownloadScope|TransmissionScope|TorrentLabelScope;
export function torrentScopeConflict(kind:ProviderImplementation,tv:TorrentScope|null,movies:TorrentScope|null):string|null {
  const names:string[]=[],roots:string[]=[];
  for(const scope of [tv,movies]){
    if(!scope)continue;
    const current='placement' in scope?(scope.placement.strategy==='category'?scope.placement.category:null):scope.category;
    for(const name of [current,scope.imported_category]){
      if(name==null)continue;
      if(kind==='qbittorrent'){
        if(!name.trim()||encoder.encode(name).length>64||/[\u0000-\u001f\u007f-\u009f\\]|\/\/|^\/|\/$/.test(name))
          return 'Use nonempty qBittorrent categories up to 64 bytes, without backslashes or empty subfolders.';
        if(names.some(other=>name===other||name.startsWith(other+'/')||other.startsWith(name+'/')))
          return 'Download and imported categories must not overlap. Choose distinct, non-nested names for both libraries.';
        names.push(name);
      }else if(kind==='transmission'||kind==='vuze'){
        if(!validTransmissionCategory(name))return 'Use a single folder name for each imported category, without spaces or slashes.';
        if(names.includes(name.toLowerCase()))return 'Download and imported categories must differ across TV and movies.';
        names.push(name.toLowerCase());
      }else{
        if(names.includes(name))return 'Download and imported labels must differ across TV and movies.';
        names.push(name);
      }
    }
    for(const path of ['directory' in scope?scope.directory:null,'completed_directory' in scope?scope.completed_directory:null]){
      if(!path)continue;
      if(roots.some(other=>nests(path,other)||nests(other,path)))return 'Download and completed directories must not overlap. Use separate folders for each library.';
      roots.push(path);
    }
  }
  return null;
}

// ---- Tracker editor drafts -------------------------------------------------------------------------
export type TrackerDraft={
  rss:boolean;automatic:boolean;interactive:boolean;minimum:string;categories:string;
  animeCategories:string;standardAnime:boolean;codecs:number[];mediums:number[];allowZeroSize:boolean;
  download_client_id:string|null;multiLanguages?:number[];failDownloads?:number[];
  rejectBlocklistedHashes?:boolean;rejectBlockedExtensions?:boolean;
  parseSeedersInDescription?:boolean;sizeElementName?:string|null;
};
export function trackerDraft(scope:(TrackerScope & FeedScope)|null|undefined,info:TrackerInfo,defaults?:TrackerScope & FeedScope):TrackerDraft{
  const base=scope??defaults;
  return {
    rss:base?.enable_rss??true,automatic:info.searchable&&(base?.enable_automatic_search??true),interactive:info.searchable&&(base?.enable_interactive_search??true),
    minimum:base?.minimum_seeders==null?'':String(base.minimum_seeders),categories:base?.categories?.join(', ')??'',
    animeCategories:base?.anime_categories?.join(', ')??'',standardAnime:base?.anime_standard_format_search??false,
    codecs:base?.codecs??[],mediums:base?.mediums??[],
    // Before the switch existed, saved feeds accepted releases without a size.
    allowZeroSize:base?.allow_zero_size??!!scope,
    download_client_id:base?.download_client_id??null,
    ...(base?.multi_languages?.length?{multiLanguages:[...base.multi_languages]}:{}),
    ...(base?.fail_downloads?.length?{failDownloads:[...base.fail_downloads]}:{}),
    ...(base?.reject_blocklisted_hashes?{rejectBlocklistedHashes:true}:{}),
    ...(base?.reject_blocked_extensions?{rejectBlockedExtensions:true}:{}),
    ...(base?.parse_seeders_in_description?{parseSeedersInDescription:true}:{}),
    ...(base?.size_element_name?{sizeElementName:base.size_element_name}:{}),
  };
}
function rssPolicy(draft:TrackerDraft){
  const minimum=draft.minimum.trim();
  if(minimum&&(!/^\d{1,7}$/.test(minimum)||Number(minimum)>1_000_000))return {problem:'Minimum seeders is a whole number from 0 to 1,000,000.'};
  return {scope:{enable_rss:draft.rss,minimum_seeders:minimum?Number(minimum):null}};
}
function preservedIndexerPolicies(draft:TrackerDraft,torrent:boolean,allowBlockedExtensions:boolean){
  return {
    ...(draft.download_client_id?{download_client_id:draft.download_client_id}:{}),
    ...(draft.multiLanguages?.length?{multi_languages:[...draft.multiLanguages]}:{}),
    ...(draft.failDownloads?.length?{fail_downloads:[...draft.failDownloads]}:{}),
    ...(torrent&&draft.rejectBlocklistedHashes?{reject_blocklisted_hashes:true}:{}),
    ...(torrent&&allowBlockedExtensions&&draft.rejectBlockedExtensions?{reject_blocked_extensions:true}:{}),
  };
}
// The feed endpoint rejects even false search flags or an empty category array.
export function feedScope(draft:TrackerDraft,domain?:MediaDomain):{scope:FeedScope}|{problem:string}{
  const policy=rssPolicy(draft);
  if(policy.problem)return {problem:policy.problem};
  return {scope:{
    ...policy.scope,
    allow_zero_size:draft.allowZeroSize,
    ...preservedIndexerPolicies(draft,true,domain!=='movies'),
    ...(draft.parseSeedersInDescription?{parse_seeders_in_description:true}:{}),
    ...(draft.sizeElementName?{size_element_name:draft.sizeElementName}:{}),
  }};
}
function trackerCategories(text:string){
  if(!text.trim())return [];
  const parts=text.split(',').map(part=>part.trim());
  const ids=parts.map(Number);
  return parts.length>64||parts.some(part=>!/^[1-9]\d{0,6}$/.test(part)||Number(part)>1_000_000)||new Set(ids).size!==ids.length?null:ids;
}
export function trackerScope(draft:TrackerDraft,info:TrackerInfo,domain:MediaDomain):{scope:TrackerScope}|{problem:string}{
  const policy=rssPolicy(draft);
  if(policy.problem)return {problem:policy.problem};
  const categories=trackerCategories(draft.categories);
  if(!categories)return {problem:'Use up to 64 distinct category IDs from 1 to 1,000,000, separated by commas.'};
  if(categories.length&&info.filters!=='filelist'&&info.filters!=='hdbits')return {problem:`${info.label} has no category ids.`};
  const scope:TrackerScope={
    ...policy.scope,
    enable_automatic_search:info.searchable&&draft.automatic,
    enable_interactive_search:info.searchable&&draft.interactive,
    categories,
    ...preservedIndexerPolicies(draft,info!==TRACKERS.fanzub,domain==='tv'),
  };
  if(info.filters==='hdbits'){
    if(draft.codecs.length)scope.codecs=draft.codecs;
    if(draft.mediums.length)scope.mediums=draft.mediums;
  }
  if(domain==='tv'&&info.filters==='filelist'){
    const anime=trackerCategories(draft.animeCategories);
    if(!anime)return {problem:'Use up to 64 distinct anime category IDs from 1 to 1,000,000, separated by commas.'};
    if(anime.length)scope.anime_categories=anime;
  }
  if(domain==='tv'&&info.filters==='anime'&&draft.standardAnime)scope.anime_standard_format_search=true;
  return {scope};
}
/** `name=value` per line; IPTorrents also accepts bare numeric category flags such as `48`. */
export function parseParameters(text:string,allowNumericNames=false):IndexerParameter[]|null{
  const lines=text.split('\n').map(line=>line.trim()).filter(Boolean);
  if(lines.length>16)return null;
  const parameters:IndexerParameter[]=[];
  for(const line of lines){
    const at=line.indexOf('=');
    if(at<0&&!(allowNumericNames&&/^\d+$/.test(line)))return null;
    const name=at<0?line:line.slice(0,at).trim(),value=at<0?'':line.slice(at+1).trim();
    if(!(allowNumericNames?/^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$/:/^[A-Za-z][A-Za-z0-9_.-]{0,63}$/).test(name)||value.length>1024||/[\u0000-\u001f\u007f]/.test(value)||parameters.some(item=>item.name.toLowerCase()===name.toLowerCase()))return null;
    parameters.push({name,value});
  }
  return parameters;
}
export type TrackerSecrets={apiKey:string;username:string;password:string;cookie:string;tvParameters:string;movieParameters:string};
/** The replacement credential bundle for a tracker, or an explanation when required fields are missing. */
export function trackerCredentials(info:TrackerInfo,secrets:TrackerSecrets,enabled:Pick<TrackerInfo,'tv'|'movies'>=info):{credentials:ProviderCredentials|null}|{problem:string}{
  switch(info.credential){
    case 'none':return {credentials:null};
    case 'api_key':return secrets.apiKey.trim()?{credentials:{kind:'api_key',api_key:secrets.apiKey.trim()}}:{problem:`${info.secretLabels[0]} is required.`};
    case 'account':{
      const username=secrets.username.trim(),password=secrets.password.trim();
      if(!username&&!info.optionalUsername)return {problem:`${info.secretLabels[0]} is required.`};
      if(!password)return {problem:`${info.secretLabels[1]} is required.`};
      return {credentials:{kind:'username_password',username,password}};
    }
    case 'feed':{
      const tv=enabled.tv?parseParameters(secrets.tvParameters,info.numericParameterNames):[];
      const movies=enabled.movies?parseParameters(secrets.movieParameters,info.numericParameterNames):[];
      const cookie=secrets.cookie.trim();
      if(tv===null||movies===null)return {problem:'Feed parameters are name=value lines (at most 16, distinct names).'};
      if(cookie&&!/^[\u0020-\u007e]{1,4096}$/.test(cookie))return {problem:'The cookie must be printable ASCII.'};
      if(!cookie&&!tv.length&&!movies.length)return {credentials:null};
      return {credentials:{kind:'feed',...(cookie?{cookie}:{}),tv_parameters:tv,movie_parameters:movies}};
    }
  }
}
