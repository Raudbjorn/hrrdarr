import test from 'node:test';
import assert from 'node:assert/strict';
import {moveWarning,labelDraft,labelScope,torrentScopeConflict} from '../src/lib/provider-draft.ts';
import {eligibleInteractiveIndexer,parseParameters,trackerCredentials,trackerDraft,trackerScope,TRACKERS,isTrackerImplementation,clientAttemptLabel,eligibleDownloadClient,indexerOptions,indexerScope,isClientImplementation,isDownloadClient,isIndexer,matchesPendingProvider,mergeProviderPages,normalizeUrlBase,parseTransmissionEndpoint,protocolOf,transmissionEndpoint,transmissionPlacementConflict,transmissionPlacementProblem,transmissionRpcUrl,validTransmissionCategory,validTransmissionDirectory,FEED_INFO,feedScope,scopeSummary,clientBinding,backoffSummary,missingForDownloads,checksReleases} from '../src/lib/provider-draft.ts';
test('provider selections survive loading another page',()=>{
 const first={id:'indexer',revision:1,name:'Indexer',enabled:true,priority:1,has_credentials:true,settings:{implementation:'torznab',endpoint:'http://x',tv:{enable_automatic_search:true},movies:null}};
 const second={id:'client',revision:1,name:'Client',enabled:true,priority:1,has_credentials:true,settings:{implementation:'qbittorrent',endpoint:'http://x',tv:{category:'tv'},movies:null}};
 const known=mergeProviderPages([], [first]);
 const after=mergeProviderPages(known, [second]);
 assert.deepEqual(after.map(provider=>provider.id),['indexer','client']);
 assert.equal(after.find(provider=>provider.id==='indexer'),first);
});
test('a re-read drops stale draft bindings but never silently clears a saved preference',()=>{
 const chosen={id:'chosen',revision:1,enabled:true,settings:{implementation:'qbittorrent',tv:{category:'shows'},movies:null}};
 const next=mergeProviderPages([chosen],[{...chosen,id:'other'}]);
 assert.equal(clientBinding('chosen',null,next,'tv','torznab'),'chosen');
 for(const clients of [[],mergeProviderPages(next,[{...chosen,enabled:false,revision:2}]),[{...chosen,settings:{...chosen.settings,tv:null}}],[{...chosen,settings:{...chosen.settings,implementation:'sabnzbd'}}]]){
  assert.equal(clientBinding('chosen',null,clients,'tv','torznab'),null);
  assert.equal(clientBinding('chosen','original',clients,'tv','torznab'),'original');
  assert.equal(clientBinding('chosen','chosen',clients,'tv','torznab'),'chosen');
  assert.equal(clientBinding(null,'chosen',clients,'tv','torznab'),null);
 }
});
test('eligibility describes saved policy, not test success or the other domain',()=>{
 const indexer={enabled:true,test_status:'success',settings:{implementation:'torznab',tv:{enable_rss:false,enable_automatic_search:true,enable_interactive_search:false,categories:[5030],anime_categories:[5070],download_client_id:'tv-id'},movies:null}};
 const tv=scopeSummary(indexer,'tv');
 assert.match(tv,/automatic search/i);assert.doesNotMatch(tv,/interactive search|RSS/i);
 assert.match(tv,/5030/);assert.match(tv,/5070/);assert.match(tv,/tv-id/);
 assert.match(scopeSummary(indexer,'movies'),/not configured/i);
 assert.match(scopeSummary({...indexer,enabled:false},'tv'),/disabled/i);
 assert.match(scopeSummary({...indexer,settings:{...indexer.settings,tv:{...indexer.settings.tv,enable_automatic_search:false}}},'tv'),/no operations/i);
 const client={enabled:true,settings:{implementation:'transmission',tv:{placement:{strategy:'category',category:'shows'}},movies:{placement:{strategy:'directory',directory:'/downloads/films'}}}};
 assert.match(scopeSummary(client,'tv'),/shows/);assert.doesNotMatch(scopeSummary(client,'tv'),/films/);
 assert.match(scopeSummary(client,'movies'),/\/downloads\/films/);
});
test('domain backoff summaries never attribute a stale or unrelated health issue to a provider',()=>{
 const check=(scope,check_key,evaluation='current')=>({identity:{scope,check_key},evaluation});
 const client=check('tv','download_client_backoff'),movies=check('movies','download_client_backoff'),indexer=check('tv','indexer_status');
 const snapshot={checks:[client,movies,indexer],issues:[{identity:client.identity,message:'One of two clients delayed.'},{identity:movies.identity,message:'Movie issue'},{identity:indexer.identity,message:'Indexer issue'}]};
 assert.equal(backoffSummary(snapshot,'tv',true),'One of two clients delayed.');
 assert.match(backoffSummary({...snapshot,checks:[{...client,evaluation:'stale'}]},'tv',true),/not current/i);
 assert.match(backoffSummary({...snapshot,issues:[]},'tv',true),/no .*reported/i);
 assert.match(backoffSummary(snapshot,'tv',false),/not current/i);
});
test('unknown creation adoption compares all submitted public settings without equating unrelated records',()=>{
 const pending={name:'shared',enabled:true,priority:3,settings:{implementation:'qbittorrent',endpoint:'http://127.0.0.1:1234',tv:{category:'tv'},movies:{category:'movies'}}};
 const stored={id:'new',revision:1,has_credentials:true,...pending,settings:{movies:{category:'movies'},tv:{category:'tv'},endpoint:pending.settings.endpoint,implementation:'qbittorrent'}};
 assert.equal(matchesPendingProvider(stored,pending),true);
 for(const change of [{name:'other'},{enabled:false},{priority:4},{settings:{...pending.settings,endpoint:'http://127.0.0.1:4321'}},{settings:{...pending.settings,movies:null}}])assert.equal(matchesPendingProvider({...stored,...change},pending),false);
 // An identical concurrent/preexisting config is only an adoption candidate, not creation attribution.
 assert.equal(matchesPendingProvider({...stored,id:'preexisting',revision:8},pending),true);
});

test('indexer draft retains false policies and bindings independently for each media scope',()=>{
 const tv={enable_rss:false,enable_automatic_search:true,enable_interactive_search:false,download_client_id:'tv-client',categories:[5000],anime_categories:[5070],anime_standard_format_search:true};
 const movies={enable_rss:true,enable_automatic_search:false,enable_interactive_search:true,download_client_id:'movie-client',categories:[2000],remove_year:true,minimum_seeders:0,required_flags:[1,128]};
 assert.equal(indexerOptions(movies).minimum_seeders,0);
 assert.equal(indexerOptions({...tv,minimum_seeders:4}).minimum_seeders,4);
 assert.match(scopeSummary({enabled:true,settings:{implementation:'torznab',tv,movies}},'movies'),/Freeleech.*Scene/);
 for(const scope of [tv,movies]){
  assert.deepEqual({...scope,...indexerOptions(scope)},scope);
  assert.deepEqual({...scope,...indexerOptions(scope),download_client_id:null},{...scope,download_client_id:null});
 }
 assert.deepEqual(indexerOptions(null),{enable_rss:true,enable_automatic_search:true,enable_interactive_search:true,download_client_id:null});
});
// Explicit choices override default indexer bindings; scoped eligibility still applies.
test('explicit download choices require an enabled client in the requested scope',()=>{
 const client=(id,tv=true,movies=true,enabled=true)=>({id,enabled,settings:{implementation:'qbittorrent',tv:tv?{category:'tv'}:null,movies:movies?{category:'movies'}:null}});
 for(const domain of ['tv','movies']){
  assert.equal(eligibleDownloadClient(client('chosen'),domain),true);
  for(const invalid of [null,client('disabled',true,true,false),client('other-scope',domain!=='tv',domain!=='movies'),{enabled:true,settings:{implementation:'torznab',tv:{},movies:{}}}])assert.equal(eligibleDownloadClient(invalid,domain),false);
 }
 // Unknown persists after reconciliation stops, so its label must not promise an active check.
 assert.equal(clientAttemptLabel('unknown'),'Outcome uncertain');
 assert.equal(clientAttemptLabel('definitely_not_submitted'),'Not submitted');
 assert.equal(clientAttemptLabel('future-state'),'future-state');
});

// SABnzbd is a usenet client: it is never an indexer and only pairs with Newznab, while qBittorrent only pairs with Torznab.
test('download client eligibility follows the indexer transfer protocol in both media scopes',()=>{
 const provider=(implementation,tv={category:'tv'},movies={category:'movies'})=>({id:implementation,enabled:true,settings:{implementation,tv,movies}});
 const sab=provider('sabnzbd'),qbit=provider('qbittorrent'),newznab=provider('newznab',{categories:[5000]},{categories:[2000]}),torznab=provider('torznab',{categories:[5000]},{categories:[2000]});
 assert.deepEqual(['torznab','newznab','qbittorrent','sabnzbd'].map(protocolOf),['torrent','usenet','torrent','usenet']);
 for(const domain of ['tv','movies']){
  assert.equal(eligibleDownloadClient(sab,domain),true);
  assert.equal(eligibleDownloadClient(sab,domain,newznab),true);
  assert.equal(eligibleDownloadClient(sab,domain,'newznab'),true);
  assert.equal(eligibleDownloadClient(sab,domain,torznab),false);
  assert.equal(eligibleDownloadClient(qbit,domain,newznab),false);
  assert.equal(eligibleDownloadClient(qbit,domain,'torznab'),true);
  assert.equal(eligibleDownloadClient(newznab,domain),false);
  assert.equal(indexerScope(sab,domain),null);
  assert.deepEqual(indexerScope(newznab,domain),newznab.settings[domain]);
 }
 assert.equal(eligibleDownloadClient(provider('sabnzbd',null),'tv',newznab),false);
 assert.deepEqual([sab,qbit,newznab,torznab].map(p=>[isIndexer(p),isDownloadClient(p)]),[[false,true],[false,true],[true,false],[true,false]]);
});

test('Transmission is a torrent download client for both domains',()=>{
 assert.equal(protocolOf('transmission'),'torrent');
 assert.equal(isClientImplementation('transmission'),true);
 for(const domain of ['tv','movies']){
  const client={id:'tx',enabled:true,settings:{implementation:'transmission',endpoint:'http://127.0.0.1:1/transmission',tv:domain==='tv'?{placement:{strategy:'category',category:'tv'}}:null,movies:domain==='movies'?{placement:{strategy:'directory',directory:'/srv/movies'}}:null}};
  assert.equal(isDownloadClient(client),true);
  assert.equal(eligibleDownloadClient(client,domain),true);
  assert.equal(eligibleDownloadClient(client,domain==='tv'?'movies':'tv'),false);
 }
});
test('Transmission endpoint composes from host, port, SSL and URL base and parses back',()=>{
 const cases=[
  [{host:'transmission.example',port:9091,useSsl:false,urlBase:'/transmission'},'http://transmission.example:9091/transmission'],
  [{host:' 10.0.0.5 ',port:443,useSsl:true,urlBase:'proxy/tx/'},'https://10.0.0.5:443/proxy/tx'],
  [{host:'[::1]',port:19091,useSsl:false,urlBase:''},'http://[::1]:19091'],
 ];
 for(const [address,endpoint] of cases){
  assert.equal(transmissionEndpoint(address),endpoint);
  const parsed=parseTransmissionEndpoint(endpoint);
  assert.equal(transmissionEndpoint(parsed),endpoint,'round trip is stable');
 }
 assert.equal(transmissionRpcUrl('http://h:1/transmission/'),'http://h:1/transmission/rpc');
 // Default ports are implicit in a URL; parsing restores them so the editor always shows a port.
 assert.deepEqual(parseTransmissionEndpoint('https://h/x'),{host:'h',port:443,useSsl:true,urlBase:'/x'});
 for(const bad of [{host:'',port:9091},{host:'bad host',port:9091},{host:'h',port:0},{host:'h',port:65536},{host:'h',port:1.5},{host:'h',port:9091,urlBase:'/a/../b'},{host:'h',port:9091,urlBase:'/a?x=1'}])
  assert.equal(transmissionEndpoint({useSsl:false,urlBase:'',...bad}),null,JSON.stringify(bad));
 for(const bad of ['ftp://h/x','http://u:p@h/x','http://h/x?y','http://h/x#f','not a url'])assert.equal(parseTransmissionEndpoint(bad),null,bad);
 assert.equal(normalizeUrlBase('///'),'');
 // Encoded bases survive a save/reopen round trip; a malformed escape is data, not an exception.
 for(const endpoint of ['http://h:9091/my%20base','http://h:9091/a%zz/b']){
  const parsed=parseTransmissionEndpoint(endpoint);
  assert.notEqual(parsed,null,endpoint);
  assert.equal(transmissionEndpoint(parsed),endpoint,endpoint);
 }
});
test('Transmission placements mirror the server rules and keep domains apart',()=>{
 for(const ok of ['tv','tv-sonarr','Movies_4K','a.b'])assert.equal(validTransmissionCategory(ok),true,ok);
 for(const bad of ['','.','..','tv/sub','tv,hd','x'.repeat(65),'tv hd'])assert.equal(validTransmissionCategory(bad),false,bad);
 for(const ok of ['/srv/tv','C:\\Downloads\\tv','D:/movies'])assert.equal(validTransmissionDirectory(ok),true,ok);
 for(const bad of ['relative/tv','/','/srv/','/srv/../etc','/srv/./tv','C:','/srv/a:b','/srv/\u0007','/srv/\u0085'])assert.equal(validTransmissionDirectory(bad),false,JSON.stringify(bad));
 assert.match(transmissionPlacementProblem({strategy:'category',category:'tv/x'}),/without slashes/);
 assert.match(transmissionPlacementProblem({strategy:'directory',directory:'tv'}),/absolute/);
 assert.equal(transmissionPlacementProblem({strategy:'directory',directory:'/srv/tv'}),null);
 const cat=category=>({strategy:'category',category}),dir=directory=>({strategy:'directory',directory});
 assert.match(transmissionPlacementConflict(cat('Media'),cat('media')),/categories must differ/);
 for(const [tv,movies] of [['/srv/media','/srv/media/movies'],['/SRV/media/tv','/srv/media'],['/srv/x','/srv/x']])assert.match(transmissionPlacementConflict(dir(tv),dir(movies)),/nested/);
 // Sibling prefixes are not nesting; mixed strategies are kept apart by label/subfolder versus directory.
 assert.equal(transmissionPlacementConflict(dir('/srv/media'),dir('/srv/media-movies')),null);
 assert.equal(transmissionPlacementConflict(cat('tv'),dir('/srv/movies')),null);
});

test('client edits omit cleared options, reject unsupported settings and keep the remote initial state',()=>{
 const base={category:'shows',recent_priority:'last',older_priority:'last',add_paused:false,tags:[2]};
 const options={imported_category:'finished',directory:'/active/tv',completed_directory:'/done/tv',seed_ratio_percent:125};
 const draft=labelDraft({...base,...options});
 assert.deepEqual(labelScope('deluge',draft,base),{scope:{...base,...options}});
 assert.deepEqual(labelScope('deluge',{...draft,imported:'',directory:'',completed:'',ratio:undefined},base),{scope:base});
 const blank=labelDraft();
 // Reasoning: Flood now supports a custom destination directory (#900); Hadouken still rejects directory overrides.
 for(const [implementation,over] of [['hadouken',{directory:'/active'}],['rtorrent',{completed:'/done'}],['utorrent',{completed:'/done'}],['aria2',{imported:'done'}],['downloadstation',{imported:'done'}],['rtorrent',{ratio:200}],['flood',{imported:'UPPERCASE'}]]){
  assert.ok('problem' in labelScope(implementation,{...blank,...over},base),implementation);
 }
 assert.equal(labelScope('flood',{...blank,directory:'/active/tv'},base).scope.directory,'/active/tv');
 const floodSaved={...base,imported_category:'done-tv',directory:'/flood/tv',extra_tags:['hd','shared'],extra_imported_tags:['archived'],additional_tags:[0,1,4]};
 const floodDraft=labelDraft(floodSaved);
 assert.deepEqual(labelScope('flood',{...floodDraft,directory:'/flood/tv-new'},base),{scope:{...floodSaved,directory:'/flood/tv-new'}});
 assert.equal(labelScope('aria2',{...blank,directory:'/active/tv'},base).scope.directory,'/active/tv');
 assert.equal(labelScope('downloadstation',{...blank,directory:'downloads/tv'},base).scope.directory,'downloads/tv');
 assert.equal(labelScope('rtorrent',blank,{...base,recent_priority:'very_low',older_priority:'low'}).scope.recent_priority,'very_low');
 assert.ok('problem' in labelScope('deluge',blank,{...base,recent_priority:'low'}));
 for(const implementation of ['flood','downloadstation']){
  for(const key of ['recent_priority','older_priority'])assert.ok('problem' in labelScope(implementation,blank,{...base,[key]:'first'}));
 }
 for(const ratio of [-1,0,1.5,100001])assert.ok('problem' in labelScope('deluge',{...draft,ratio},base));
 for(const ratio of [1,100000])assert.equal(labelScope('deluge',{...draft,ratio},base).scope.seed_ratio_percent,ratio);
 for(const directory of ['C:\\path','relative','/','/a/../b','/path/','/T V','/a,b','/x;rm','/x$y'])assert.ok('problem' in labelScope('rtorrent',{...blank,directory},base),directory);
 assert.equal(labelScope('rtorrent',{...blank,directory:'/srv/Show_1-2.3'},base).scope.directory,'/srv/Show_1-2.3');
 for(const [state,paused,extra] of [['started',false,{}],['stopped',true,{}],['forced',false,{utorrent_initial_state:'forced'}],['paused',true,{utorrent_initial_state:'paused'}]]){
  const expected={...base,add_paused:paused,...extra};
  assert.equal(labelDraft(expected).initial,state);
  assert.deepEqual(labelScope('utorrent',{...blank,initial:state},base),{scope:expected});
 }
});
test('active and imported categories, destination folders and hidden scopes stay isolated',()=>{
 const shows={category:'shows',imported_category:'done',directory:'/active/shows',completed_directory:'/done/shows'};
 const films={category:'films',imported_category:'archive',directory:'/active/films',completed_directory:'/done/films'};
 assert.equal(torrentScopeConflict('deluge',shows,films),null);
 for(const change of [{category:'done'},{imported_category:'shows'},{imported_category:'done'},{imported_category:'films'},{directory:'/DONE/shows/films'},{completed_directory:'/ACTIVE'}]){
  assert.ok(torrentScopeConflict('deluge',shows,{...films,...change}),JSON.stringify(change));
 }
 const tx={placement:{strategy:'category',category:'shows'},imported_category:'done'};
 assert.ok(torrentScopeConflict('transmission',tx,{placement:{strategy:'category',category:'DONE'}}));
 assert.equal(torrentScopeConflict('transmission',tx,{placement:{strategy:'directory',directory:'/downloads/films'}}),null);
 assert.ok(torrentScopeConflict('qbittorrent',{category:'tv',imported_category:'archive/tv'},{category:'archive'}));
 assert.equal(torrentScopeConflict('qbittorrent',{category:'tv',imported_category:'archive/tv'},{category:'archive/movies'}),null);
 assert.equal(torrentScopeConflict('qbittorrent',null,{category:'movies',imported_category:null}),null);
});

test('NZBGet is a usenet download client for both domains and never accepts torrents',()=>{
 assert.equal(protocolOf('nzbget'),'usenet');
 assert.equal(isClientImplementation('nzbget'),true);
 const newznab={id:'nz',enabled:true,settings:{implementation:'newznab',endpoint:'http://127.0.0.1:1',tv:{categories:[5030]},movies:null}};
 for(const domain of ['tv','movies']){
  const client={id:'ng',enabled:true,settings:{implementation:'nzbget',endpoint:'http://127.0.0.1:6789',tv:domain==='tv'?{category:'tv'}:null,movies:domain==='movies'?{category:'movies'}:null}};
  assert.equal(isDownloadClient(client),true);
  assert.equal(eligibleDownloadClient(client,domain),true);
  assert.equal(eligibleDownloadClient(client,domain==='tv'?'movies':'tv'),false);
 }
});

test('Deluge is a torrent download client for both domains and is never bound to a usenet indexer',()=>{
 assert.equal(protocolOf('deluge'),'torrent');
 assert.equal(isClientImplementation('deluge'),true);
 for(const domain of ['tv','movies']){
  const client={id:'dg',enabled:true,settings:{implementation:'deluge',endpoint:'http://127.0.0.1:8112',tv:domain==='tv'?{category:'tv'}:null,movies:domain==='movies'?{category:'movies'}:null}};
  assert.equal(isDownloadClient(client),true);
  assert.equal(eligibleDownloadClient(client,domain),true);
  assert.equal(eligibleDownloadClient(client,domain==='tv'?'movies':'tv'),false);
  assert.equal(eligibleDownloadClient(client,domain,'newznab'),false);
  assert.equal(eligibleDownloadClient(client,domain,'torznab'),true);
 }
});

test('rTorrent is a torrent download client for both domains',()=>{
 assert.equal(protocolOf('rtorrent'),'torrent');
 assert.equal(isClientImplementation('rtorrent'),true);
 const client={id:'rt',enabled:true,settings:{implementation:'rtorrent',endpoint:'http://127.0.0.1/RPC2',tv:{category:'tv'},movies:null}};
 assert.equal(isDownloadClient(client),true);
 assert.equal(eligibleDownloadClient(client,'tv','torznab'),true);
 assert.equal(eligibleDownloadClient(client,'tv','newznab'),false);
});

test('uTorrent is a torrent download client for both domains',()=>{
 assert.equal(protocolOf('utorrent'),'torrent');
 assert.equal(isClientImplementation('utorrent'),true);
 const client={id:'ut',enabled:true,settings:{implementation:'utorrent',endpoint:'http://127.0.0.1:8080/gui',tv:null,movies:{category:'movies'}}};
 assert.equal(isDownloadClient(client),true);
 assert.equal(eligibleDownloadClient(client,'movies','torznab'),true);
 assert.equal(eligibleDownloadClient(client,'movies','newznab'),false);
});

test('Aria2 is a torrent download client for both domains',()=>{
 assert.equal(protocolOf('aria2'),'torrent');
 assert.equal(isClientImplementation('aria2'),true);
 const client={id:'a2',enabled:true,settings:{implementation:'aria2',endpoint:'http://127.0.0.1:6800/jsonrpc',tv:null,movies:{category:'movies'}}};
 assert.equal(isDownloadClient(client),true);
 assert.equal(eligibleDownloadClient(client,'movies','torznab'),true);
 assert.equal(eligibleDownloadClient(client,'movies','newznab'),false);
});

test('Flood is a torrent download client for both domains',()=>{
 assert.equal(protocolOf('flood'),'torrent');
 assert.equal(isClientImplementation('flood'),true);
 const client={id:'fl',enabled:true,settings:{implementation:'flood',endpoint:'http://127.0.0.1:3000',tv:null,movies:{category:'movies'}}};
 assert.equal(isDownloadClient(client),true);
 assert.equal(eligibleDownloadClient(client,'movies','torznab'),true);
 assert.equal(eligibleDownloadClient(client,'movies','newznab'),false);
});

test('Download Station is a torrent download client for both domains',()=>{
 assert.equal(protocolOf('downloadstation'),'torrent');
 assert.equal(isClientImplementation('downloadstation'),true);
 const client={id:'ds',enabled:true,settings:{implementation:'downloadstation',endpoint:'https://nas.example:5001',tv:null,movies:{category:'movies'}}};
 assert.equal(isDownloadClient(client),true);
 assert.equal(eligibleDownloadClient(client,'movies','torznab'),true);
 assert.equal(eligibleDownloadClient(client,'movies','newznab'),false);
});

test('tracker table mirrors the server: domains, search capability, protocol and indexer membership',()=>{
 assert.deepEqual(Object.keys(TRACKERS).sort(),['broadcasthenet','fanzub','filelist','hdbits','iptorrents','nyaa','passthepopcorn','torrentleech','torrentpotato']);
 assert.deepEqual(Object.entries(TRACKERS).filter(([,i])=>!i.searchable).map(([k])=>k).sort(),['iptorrents','torrentleech']);
 for(const [kind,info] of Object.entries(TRACKERS)){
  const draft=trackerDraft({categories:[1]},info);
  assert.equal('scope' in trackerScope(draft,info,info.tv?'tv':'movies'),['filelist','hdbits'].includes(kind),kind);
 }
 for(const [kind,tv,movies] of [['broadcasthenet',true,false],['fanzub',true,false],['torrentleech',true,false],['passthepopcorn',false,true],['torrentpotato',false,true],['nyaa',true,true]])assert.deepEqual([TRACKERS[kind].tv,TRACKERS[kind].movies],[tv,movies],kind);
 assert.equal(protocolOf('fanzub'),'usenet');
 assert.equal(protocolOf('nyaa'),'torrent');
 assert.equal(isTrackerImplementation('hdbits'),true);
 assert.equal(isTrackerImplementation('torznab'),false);
 for(const kind of Object.keys(TRACKERS))assert.equal(isIndexer({settings:{implementation:kind}}),true,kind);
 assert.equal(isIndexer({settings:{implementation:'torrentrss'}}),true);
 assert.equal(isIndexer({settings:{implementation:'qbittorrent'}}),false);
});

test('tracker scopes resolve the operation policy for the shared RSS and search panels',()=>{
 const provider=(implementation,scope)=>({settings:{implementation,tv:scope,movies:null}});
 assert.deepEqual(indexerScope(provider('hdbits',{enable_rss:true,enable_automatic_search:true,enable_interactive_search:false}),'tv'),{enable_rss:true,enable_automatic_search:true,enable_interactive_search:false,download_client_id:null});
 assert.equal(indexerScope(provider('hdbits',{enable_rss:true}),'movies'),null);
 // Feeds and RSS-only trackers never offer a search, and all indexers carry optional client bindings (#899).
 assert.deepEqual(indexerScope(provider('torrentrss',{enable_rss:true,minimum_seeders:null}),'tv'),{enable_rss:true,enable_automatic_search:false,enable_interactive_search:false,download_client_id:null});
 assert.equal(indexerScope(provider('torrentrss',{enable_rss:true,minimum_seeders:null,download_client_id:'feed-c1'}),'tv').download_client_id,'feed-c1');
 assert.equal(indexerScope(provider('hdbits',{enable_rss:true,enable_automatic_search:true,enable_interactive_search:true,download_client_id:'tracker-c1'}),'tv').download_client_id,'tracker-c1');
 assert.equal(indexerScope(provider('iptorrents',{enable_rss:true,enable_automatic_search:false,enable_interactive_search:false}),'tv').enable_interactive_search,false);
 assert.equal(indexerScope(provider('qbittorrent',{category:'tv'}),'tv'),null);
 assert.equal(indexerScope(provider('torznab',{enable_rss:true,enable_automatic_search:true,enable_interactive_search:true,download_client_id:'c1',categories:[5000],anime_categories:[]}),'tv').download_client_id,'c1');
 // A usenet tracker only pairs with usenet clients.
 const client=(implementation)=>({id:implementation,enabled:true,settings:{implementation,tv:{category:'tv'},movies:null}});
 assert.equal(eligibleDownloadClient(client('sabnzbd'),'tv','fanzub'),true);
 assert.equal(eligibleDownloadClient(client('qbittorrent'),'tv','fanzub'),false);
 assert.equal(eligibleDownloadClient(client('qbittorrent'),'tv','nyaa'),true);
});

test('generic RSS sends only feed scope keys, never tracker search, category or binding fields',()=>{
 const draft=trackerDraft({enable_rss:false,minimum_seeders:0},FEED_INFO);
 assert.equal(draft.interactive,false);assert.equal(draft.automatic,false);
 // Old API drafts accepted missing sizes. New templates opt out explicitly.
 assert.deepEqual(feedScope({...draft,automatic:true,interactive:true,categories:'2'}),{scope:{enable_rss:false,minimum_seeders:0,allow_zero_size:true}});
 assert.deepEqual(feedScope({...draft,rss:true,minimum:''}),{scope:{enable_rss:true,minimum_seeders:null,allow_zero_size:true}});
 assert.deepEqual(feedScope({...draft,minimum:'1000000'}),{scope:{enable_rss:false,minimum_seeders:1000000,allow_zero_size:true}});
 const fresh=trackerDraft(null,FEED_INFO,{allow_zero_size:false});
 assert.equal(feedScope(fresh).scope.allow_zero_size,false);
 const edited=trackerDraft({allow_zero_size:false},FEED_INFO,{allow_zero_size:true});
 assert.equal(feedScope(edited).scope.allow_zero_size,false);
 for(const minimum of ['-1','1000001','1.5'])assert.ok('problem' in feedScope({...draft,minimum}));
 assert.deepEqual(trackerCredentials(FEED_INFO,{cookie:'uid=7',tvParameters:'kind=tv',movieParameters:'kind=films'}),{credentials:{kind:'feed',cookie:'uid=7',tv_parameters:[{name:'kind',value:'tv'}],movie_parameters:[{name:'kind',value:'films'}]}});
 assert.equal(eligibleInteractiveIndexer({enabled:true,settings:{implementation:'torrentrss',tv:{enable_rss:true},movies:null}},'tv'),false);
});
test('tracker drafts validate scopes before anything is sent',()=>{
 const hdbits=TRACKERS.hdbits,nyaa=TRACKERS.nyaa,ipt=TRACKERS.iptorrents;
 const draft=(over={})=>({...trackerDraft(null,hdbits),...over});
 assert.deepEqual(trackerScope(draft({minimum:'5',categories:'2, 7'}),hdbits,'tv'),{scope:{enable_rss:true,enable_automatic_search:true,enable_interactive_search:true,minimum_seeders:5,categories:[2,7]}});
 for(const bad of [{minimum:'-1'},{minimum:'1000001'},{minimum:'x'},{categories:'0'},{categories:'1000001'},{categories:'1,1'},{categories:'a'}])assert.ok('problem' in trackerScope(draft(bad),hdbits,'tv'),JSON.stringify(bad));
 assert.ok('problem' in trackerScope(draft({categories:'1'}),nyaa,'tv'),'categories only where the tracker has them');
 // An RSS-only tracker can never send a search flag, whatever the draft says.
 assert.deepEqual(trackerScope(draft(),ipt,'tv'),{scope:{enable_rss:true,enable_automatic_search:false,enable_interactive_search:false,minimum_seeders:null,categories:[]}});
 assert.equal(trackerDraft(null,ipt).automatic,false);
 assert.equal(trackerDraft(null,ipt).interactive,false);
});
test('tracker-specific filters survive edits without crossing media or provider boundaries',()=>{
 const hd=TRACKERS.hdbits,filelist=TRACKERS.filelist;
 const defaults={categories:[2,3],codecs:[1,5],mediums:[3,6]};
 for(const domain of ['tv','movies']){
  const scope=trackerScope(trackerDraft(null,hd,defaults),hd,domain).scope;
  assert.deepEqual(scope.categories,[2,3]);
  assert.deepEqual(scope.codecs,[1,5]);
  assert.deepEqual(scope.mediums,[3,6]);
  const edit=trackerDraft(scope,hd);
  edit.mediums=[];
  const saved=trackerScope(edit,hd,domain).scope;
  assert.deepEqual(saved.codecs,[1,5]);assert.ok(!('mediums' in saved));
  assert.ok(!('allow_zero_size' in saved));
 }
 const categories={enable_rss:false,enable_automatic_search:false,enable_interactive_search:true,minimum_seeders:3,categories:[21,23],anime_categories:[24,15]};
 const tv=trackerDraft(categories,filelist);
 assert.equal(tv.categories,'21, 23');
 assert.deepEqual(trackerScope(tv,filelist,'tv').scope,categories);
 assert.deepEqual(trackerScope({...tv,categories:''},filelist,'tv').scope.anime_categories,[24,15]);
 assert.ok(!('anime_categories' in trackerScope(tv,filelist,'movies').scope));
 const limit=Array.from({length:64},(_,i)=>i+1).join(',');
 assert.equal(trackerScope({...tv,animeCategories:limit},filelist,'tv').scope.anime_categories.length,64);
 for(const bad of ['0','2,2','1,,2','1000001',limit+',65'])assert.ok('problem' in trackerScope({...tv,animeCategories:bad},filelist,'tv'));
 for(const info of [TRACKERS.nyaa,TRACKERS.fanzub]){
  const draft=trackerDraft({anime_standard_format_search:true},info);
  assert.equal(trackerScope(draft,info,'tv').scope.anime_standard_format_search,true);
  assert.ok(!('anime_standard_format_search' in trackerScope(draft,info,'movies').scope));
  assert.ok(!('anime_standard_format_search' in trackerScope(draft,hd,'tv').scope));
 }
 // Saved API/V3 policies and RSS parser hints survive UI draft round-trips without being cleared,
 // and clearing a stale/deleted client binding removes download_client_id cleanly.
 const savedFeed={enable_rss:true,minimum_seeders:5,allow_zero_size:false,download_client_id:'c-1',multi_languages:[1,2],fail_downloads:[0],reject_blocklisted_hashes:true,reject_blocked_extensions:true,parse_seeders_in_description:true,size_element_name:'customSize'};
 const feedDraft=trackerDraft(savedFeed,FEED_INFO);
 assert.equal(feedDraft.download_client_id,'c-1');
 assert.deepEqual(feedScope(feedDraft,'tv').scope,savedFeed);
 assert.ok(!('download_client_id' in feedScope({...feedDraft,download_client_id:null},'tv').scope));
 assert.ok(!('reject_blocked_extensions' in feedScope(feedDraft,'movies').scope));
 const savedTracker={enable_rss:true,enable_automatic_search:true,enable_interactive_search:true,minimum_seeders:3,categories:[],download_client_id:'c-1',multi_languages:[2],fail_downloads:[1],reject_blocklisted_hashes:true,reject_blocked_extensions:true};
 const nyaaDraft=trackerDraft(savedTracker,TRACKERS.nyaa);
 assert.equal(nyaaDraft.download_client_id,'c-1');
 assert.deepEqual(trackerScope(nyaaDraft,TRACKERS.nyaa,'tv').scope,savedTracker);
 assert.ok(!('download_client_id' in trackerScope({...nyaaDraft,download_client_id:null},TRACKERS.nyaa,'tv').scope));
 assert.ok(!('reject_blocked_extensions' in trackerScope(nyaaDraft,TRACKERS.nyaa,'movies').scope));
 const fanzubDraft=trackerDraft({...savedTracker,reject_blocklisted_hashes:true,reject_blocked_extensions:true},TRACKERS.fanzub);
 assert.ok(!('reject_blocklisted_hashes' in trackerScope(fanzubDraft,TRACKERS.fanzub,'tv').scope));
 assert.ok(!('reject_blocked_extensions' in trackerScope(fanzubDraft,TRACKERS.fanzub,'tv').scope));
 assert.equal(trackerScope(fanzubDraft,TRACKERS.fanzub,'tv').scope.download_client_id,'c-1');
});

test('tracker credentials are built from write-only fields only',()=>{
 const secrets=(over={})=>({apiKey:'',username:'',password:'',cookie:'',tvParameters:'',movieParameters:'',...over});
 assert.deepEqual(trackerCredentials(TRACKERS.fanzub,secrets()),{credentials:null});
 assert.deepEqual(trackerCredentials(TRACKERS.broadcasthenet,secrets({apiKey:' key '})),{credentials:{kind:'api_key',api_key:'key'}});
 assert.ok('problem' in trackerCredentials(TRACKERS.broadcasthenet,secrets()));
 assert.deepEqual(trackerCredentials(TRACKERS.filelist,secrets({username:'u',password:'p'})),{credentials:{kind:'username_password',username:'u',password:'p'}});
 assert.ok('problem' in trackerCredentials(TRACKERS.hdbits,secrets({username:'u'})));
 assert.ok('problem' in trackerCredentials(TRACKERS.hdbits,secrets({password:'key'})));
 assert.ok('problem' in trackerCredentials(TRACKERS.torrentpotato,secrets({username:'u',password:'  '})));
 assert.deepEqual(trackerCredentials(TRACKERS.torrentpotato,secrets({password:' key '})),{credentials:{kind:'username_password',username:'',password:'key'}});
 assert.deepEqual(trackerCredentials(TRACKERS.iptorrents,secrets({cookie:'uid=7',tvParameters:'u=7\ntp=abc\n48'})),{credentials:{kind:'feed',cookie:'uid=7',tv_parameters:[{name:'u',value:'7'},{name:'tp',value:'abc'},{name:'48',value:''}],movie_parameters:[]}});
 assert.deepEqual(trackerCredentials(TRACKERS.nyaa,secrets()),{credentials:null});
 assert.ok('problem' in trackerCredentials(TRACKERS.nyaa,secrets({tvParameters:'bad name=1'})));
 assert.equal(parseParameters('a=1\nA=2'),null,'names are case-insensitively distinct');
 assert.equal(parseParameters(Array.from({length:17},(_,i)=>`p${i}=1`).join('\n')),null);
 assert.deepEqual(parseParameters(''),[]);
});

test('tracker feed editors preserve anonymous access and validate tracker-specific parameter names',()=>{
 const secrets=(tvParameters='')=>({apiKey:'',username:'',password:'',cookie:'',tvParameters,movieParameters:''});
 assert.equal(TRACKERS.fanzub.credential,'feed');
 assert.deepEqual(trackerCredentials(TRACKERS.fanzub,secrets()),{credentials:null});
 assert.deepEqual(trackerCredentials(TRACKERS.fanzub,secrets('cat=anime')),{credentials:{kind:'feed',tv_parameters:[{name:'cat',value:'anime'}],movie_parameters:[]}});
 for(const kind of ['nyaa','fanzub'])assert.ok('problem' in trackerCredentials(TRACKERS[kind],secrets('48=')));
 assert.deepEqual(trackerCredentials(TRACKERS.iptorrents,secrets('48=')),{credentials:{kind:'feed',tv_parameters:[{name:'48',value:''}],movie_parameters:[]}});
});
test('read-only release search offers enabled interactive tracker scopes and excludes feeds',()=>{
 const provider=(implementation,tv={enable_interactive_search:true},movies=null,enabled=true)=>({enabled,settings:{implementation,tv,movies}});
 for(const kind of ['nyaa','hdbits','torznab','newznab']){
  assert.equal(eligibleInteractiveIndexer(provider(kind),'tv'),true);
  assert.equal(eligibleInteractiveIndexer(provider(kind),'movies'),false);
  assert.equal(eligibleInteractiveIndexer(provider(kind,{enable_interactive_search:false}),'tv'),false);
  assert.equal(eligibleInteractiveIndexer(provider(kind,{},null,false),'tv'),false);
 }
 for(const kind of ['torrentrss','iptorrents','torrentleech','qbittorrent'])assert.equal(eligibleInteractiveIndexer(provider(kind,{}),'tv'),false);
});

test('feed parameters require equals except for IPTorrents numeric category flags',()=>{
 for(const text of ['token','token value','48'])assert.equal(parseParameters(text),null);
 assert.deepEqual(parseParameters('token='),[{name:'token',value:''}]);
 assert.deepEqual(parseParameters('48',true),[{name:'48',value:''}]);
 assert.deepEqual(parseParameters('48=',true),[{name:'48',value:''}]);
 for(const text of ['token','48abc'])assert.equal(parseParameters(text,true),null);
 const secrets={apiKey:'',username:'',password:'',cookie:'',tvParameters:'token',movieParameters:''};
 for(const kind of ['nyaa','fanzub','iptorrents'])assert.ok('problem' in trackerCredentials(TRACKERS[kind],secrets));
});

test('replacement credentials skip disabled feed drafts without clearing them',()=>{
 const retained={apiKey:'',username:'',password:'',cookie:'',tvParameters:'token',movieParameters:'key=x'};
 for(const tv of [false,true]){
  const draft=tv?{...retained,tvParameters:'key=x',movieParameters:'token'}:retained;
  const enabled={tv,movies:!tv};
  const active=[{name:'key',value:'x'}];
  // Hidden invalid lines do not block replacement. Hidden valid lines cannot leak into it either.
  for(const hidden of ['token','other=secret']){
   const input={...draft,[tv?'movieParameters':'tvParameters']:hidden};
   assert.deepEqual(trackerCredentials(FEED_INFO,input,enabled),{credentials:{kind:'feed',tv_parameters:tv?active:[],movie_parameters:tv?[]:active}});
  }
  assert.ok('problem' in trackerCredentials(FEED_INFO,draft,{tv:true,movies:true}));
 }
});

test('Tribler is eligible only for TV torrent bindings',()=>{
 const providers=[{id:'tribler',revision:1,enabled:true,settings:{implementation:'tribler',tv:{category:'series'},movies:null}}];
 assert.equal(clientBinding('tribler',null,providers,'tv','torznab'),'tribler');
 assert.equal(clientBinding('tribler',null,providers,'movies','torznab'),null);
 assert.equal(clientBinding('tribler',null,providers,'tv','newznab'),null);
});
test('Pneumatic accepts both Usenet domains and rejects torrents',()=>{
 const providers=[{id:'kodi',revision:1,enabled:true,settings:{implementation:'pneumatic',tv:{category:'series'},movies:{category:'films'}}}];
 for(const media of ['tv','movies']){
  assert.equal(clientBinding('kodi',null,providers,media,'newznab'),'kodi');
  assert.equal(clientBinding('kodi',null,providers,media,'torznab'),null);
 }
});

test('downloads are ready only when a client can take what an indexer offers',()=>{
  const provider=(implementation,tv={},movies={},enabled=true)=>({enabled,settings:{implementation,tv,movies}});
  const torrent=provider('qbittorrent'),usenet=provider('sabnzbd'),torznab=provider('torznab'),newznab=provider('newznab');
  for(const [providers,need] of [
    [[],'a download client and an indexer'],
    [[torrent],'an indexer'],
    [[torznab],'a torrent download client'],
    [[torrent,newznab],'a Usenet download client'],
    [[torznab,newznab],'a torrent or Usenet download client'],
    [[torrent,torznab],null],
    [[torrent,newznab,torznab],null],
    [[torrent,newznab,usenet],null],
    [[torrent,provider('torznab',{},{},false)],'an indexer'],
    [[torrent,provider('torznab',{enable_rss:false})],'an indexer'],
    [[provider('qbittorrent',null),torznab],'a torrent download client'],
  ])assert.equal(missingForDownloads(providers,'tv'),need);
  assert.equal(missingForDownloads([torrent,provider('torznab',{},null)],'movies'),'an indexer');
});

test('release checks count only when their schedule still matches the indexer and a client',()=>{
  const indexer={id:'i',revision:2,enabled:true,settings:{implementation:'torznab',tv:{},movies:{}}};
  const client={id:'c',revision:1,enabled:true,settings:{implementation:'qbittorrent',tv:{},movies:{}}};
  const schedule=(target={},enabled=true)=>({enabled,target:{media_type:'tv',indexer_id:'i',indexer_revision:2,client_id:null,client_revision:null,...target}});
  const checks=(...schedules)=>checksReleases([indexer,client],schedules,'tv');
  assert.equal(checks(schedule()),true);
  assert.equal(checks(schedule({client_id:'c',client_revision:1})),true);
  for(const stale of [[],[schedule({},false)],[schedule({media_type:'movies'})],[schedule({indexer_revision:1})],[schedule({indexer_id:'gone'})],[schedule({client_id:'c',client_revision:9})]])
    assert.equal(checks(...stale),false);
  assert.equal(checksReleases([indexer],[schedule()],'tv'),false);
  // The server's default selection uses only a bound client; an explicit one overrides the binding.
  const bound={...indexer,settings:{implementation:'torznab',tv:{download_client_id:'other'},movies:{}}};
  assert.equal(checksReleases([bound,client],[schedule()],'tv'),false);
  assert.equal(checksReleases([bound,client],[schedule({client_id:'c',client_revision:1})],'tv'),true);
  assert.match(missingForDownloads([bound,client],'tv'),/chosen for your indexer/);
  assert.equal(missingForDownloads([bound,{...client,id:'other'}],'tv'),null);
});

test('only a new address or category warns about waiting downloads',()=>{
  const client=(implementation,endpoint,category,extra={})=>({name:'Client',enabled:true,priority:1,settings:{implementation,endpoint,tv:{category},movies:null},...extra});
  const saved=client('qbittorrent','http://one','tv');
  assert.equal(moveWarning(3,saved,client('qbittorrent','http://one','tv',{name:'Renamed',priority:5})),null);
  assert.equal(moveWarning(3,saved,{...client('qbittorrent','http://one','tv'),settings:{...saved.settings,movies:{category:'movies'}}}),null);
  assert.equal(moveWarning(0,saved,client('qbittorrent','http://two','tv')),null);
  assert.match(moveWarning(1,saved,client('qbittorrent','http://two','tv')),/^1 download is waiting.*cannot find/);
  assert.match(moveWarning(3,saved,client('qbittorrent','http://one','other')),/^3 downloads are waiting/);
  const placed=category=>({...client('transmission','http://one','tv'),settings:{...client('transmission','http://one','tv').settings,tv:{placement:{kind:'category',category}}}});
  assert.match(moveWarning(1,placed('tv'),placed('other')),/^1 download is waiting/);
  assert.match(moveWarning(2,client('sabnzbd','http://one','tv'),client('sabnzbd','http://two','tv')),/when the address changes/);
});
