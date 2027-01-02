import test from 'node:test';
import { getIndexerOptions, saveIndexerOptions, getUiSettings, saveUiSettings, getSceneRefresh, updateSceneRefresh, selectedSeriesSeasons, saveSelectedSeasons } from '../src/lib/api.ts';
import assert from 'node:assert/strict';
import { listSearchCommands, getSearchCommand, createSearchCommand, cancelSearchCommand, listSearchResults, grabSearchResult, getProcessingPolicy, saveProcessingPolicy, listDownloadProcessing, processDownloads, cancelDownloadProcessing, listQualityProfiles, getReleasePolicy, saveReleasePolicy, searchReleases, listRssCommands, createRssCommand, cancelRssCommand, listRssCandidates, listRssSchedules, saveRssSchedule, listBlocklistClearCommands, createBlocklistClearCommand, getBlocklistClearCommand, cancelBlocklistClearCommand, deleteBlocklistClearCommand, loadSeries, loadEpisodes, previewImport, listLibrary, getLibrary, lookupLibrary, addLibrary, updateLibrary, listEpisodes, monitorEpisode, previewManualImport, getImport, executeImport, listProviders, getProviderSchema, getProvider, createProvider, updateProvider, deleteProvider, testProvider, listCommands, getCommand, createCommand, cancelCommand, deleteCommand, listRefreshSchedules, saveRefreshSchedule, deleteRefreshSchedule, getQueueSnapshot, listMetadataSchedules, cancelMetadataPass, listMetadataCommands, createMetadataCommand, getMetadataCommand, cancelMetadataCommand, deleteMetadataCommand, listBlocklist, deleteBlocklistEntry, deleteBlocklistEntries, getTvNaming, updateTvNaming, getTvNamingExamples, getMovieNaming, updateMovieNaming, getMovieNamingExamples } from '../src/lib/api.ts';

// These stubs verify client behavior; Rust handler tests establish the wire specimens.
async function withFetch(stub, run) {
  const original = globalThis.fetch;
  globalThis.fetch = stub;
  try { await run(); } finally { globalThis.fetch = original; }
}
const json = (value, status = 200) => new Response(JSON.stringify(value), { status });
const preview = { episode_id: 7, source: '/source.mkv', destination: '/tv/file.mkv', mode: 'copy' };

test('library wrappers preserve null facts and target the selected series', async () => {
  const series = [{ id: 1, title: 'Show', year: null, path: '/tv', poster: null }];
  const episodes = [{ id: 7, season: 0, number: 1, title: 'Special', file_path: null }];
  const paths = [];
  await withFetch(async (path, options) => {
    paths.push(path);
    assert.ok(options.signal instanceof AbortSignal);
    assert.equal(options.method, undefined);
    return json(path === '/api/v1/series' ? series : episodes);
  }, async () => {
    assert.deepEqual(await loadSeries(), { ok: true, data: series });
    assert.deepEqual(await loadEpisodes(1), { ok: true, data: episodes });
  });
  assert.deepEqual(paths, ['/api/v1/series', '/api/v1/series/1/episodes']);
  await withFetch(async () => json([]), async () => {
    assert.deepEqual(await loadSeries(), { ok: true, data: [] });
    assert.deepEqual(await loadEpisodes(1), { ok: true, data: [] });
  });
});

test('selected seasons require scoped owners and a revision for every changed series', async () => {
  const updates = [
    {id:3, expected_season_revision:'a'.repeat(64), patch:{seasons:[{number:0,monitored:false}]}},
    {id:7, expected_season_revision:'b'.repeat(64), patch:{seasons:[{number:2026,monitored:true}]}},
  ];
  const requests = [];
  await withFetch(async (path, options) => {
    requests.push([path,options.method,options.body]);
    return options.method === 'PUT'
      ? json({error:{code:'season_selection_changed',message:'Reload'}},409) : json({items:[]});
  }, async () => {
    for (const ids of [[], [3,3], [-1], Array.from({length:26}, (_,i)=>i+1)]) {
      assert.equal((await selectedSeriesSeasons(ids)).ok,false);
    }
    assert.equal((await saveSelectedSeasons([updates[0],{id:7,patch:updates[1].patch}])).ok,false);
    assert.equal((await saveSelectedSeasons([updates[0],updates[0]])).ok,false);
    await selectedSeriesSeasons([3,7]);
    assert.deepEqual(await saveSelectedSeasons(updates), {
      ok:false,status:409,code:'season_selection_changed',error:'Reload',
    });
  });
  assert.deepEqual(requests,[
    ['/api/v1/tv/series?ids=3%2C7&include_seasons=true',undefined,undefined],
    ['/api/v1/tv/series/bulk','PUT',JSON.stringify({items:updates})],
  ]);
});

test('preview serializes the request and preserves the typed operation target', async () => {
  const operation = { id: '0d3a11d1-4aba-4dd7-913d-d4b50a9065b3', target: { media_type: 'episode', id: 7 }, status: 'preview', message: 'Ready' };
  await withFetch(async (path, options) => {
    assert.equal(path, '/api/v1/imports');
    assert.equal(options.method, 'POST');
    assert.equal(options.headers['content-type'], 'application/json');
    assert.deepEqual(JSON.parse(options.body), preview);
    return json(operation);
  }, async () => assert.deepEqual(await previewImport(preview), { ok: true, data: operation }));
});

test('HTTP failures support legacy and structured errors without treating them as data', async () => {
  for (const [body, status, message] of [
    [{ error: 'Legacy failure' }, 400, 'Legacy failure'],
    [{ error: { code: 'library_conflict', message: 'Conflict' } }, 409, 'Conflict'],
    [{ unrelated: true }, 503, 'API request failed (503).'],
  ]) {
    await withFetch(async () => json(body, status), async () => {
      for (const call of [loadSeries, () => loadEpisodes(1), () => previewImport(preview)]) {
        assert.deepEqual(await call(), { ok: false, error: message });
      }
    });
  }
});

test('non-JSON, absent bodies and network failures return errors', async () => {
  for (const [stub, message] of [
    [async () => new Response('<html>unavailable</html>', { status: 502 }), 'The connection to hrrdarr was interrupted. Try again.'],
    [async () => new Response('<html>unavailable</html>', { status: 500 }), 'Invalid API response (500).'],
    [async () => new Response('broken', { status: 200 }), 'Invalid API response (200).'],
    [async () => new Response(null, { status: 204 }), 'Empty API response (204).'],
    [async () => { throw new TypeError('Failed to fetch'); }, 'The connection to hrrdarr was interrupted. Try again.'],
  ]) {
    await withFetch(stub, async () => assert.deepEqual(await loadSeries(), { ok: false, error: message }));
  }
});

test('unsafe response integers are rejected even when nested', async () => {
  for (const body of ['[{"id":9007199254740993}]', '{"target":{"media_type":"episode","id":9007199254740993}}']) {
    await withFetch(async () => new Response(body), async () => {
      const result = await loadSeries();
      assert.equal(result.ok, false);
      assert.match(result.error, /safe range/);
    });
  }
});

test('invalid outgoing IDs never invoke fetch', async () => {
  let calls = 0;
  await withFetch(async () => { calls++; throw new Error('must not fetch'); }, async () => {
    for (const id of [0, -1, 1.5, NaN, Infinity, Number.MAX_SAFE_INTEGER + 1]) {
      assert.equal((await loadEpisodes(id)).ok, false);
      assert.equal((await previewImport({ ...preview, episode_id: id })).ok, false);
    }
  });
  assert.equal(calls, 0);
});

test('response cap counts streamed bytes, cancels oversized body, and releases lock', async () => {
  let cancelled = false;
  let stream;
  await withFetch(async () => {
    stream = new ReadableStream({
      start(controller) {
        controller.enqueue(new Uint8Array(4 * 1024 * 1024));
        controller.enqueue(new Uint8Array(4 * 1024 * 1024 + 1));
      },
      cancel() { cancelled = true; },
    });
    return new Response(stream);
  }, async () => assert.deepEqual(await loadSeries(), { ok: false, error: 'API response exceeds 8 MiB.' }));
  assert.equal(cancelled, true);
  assert.equal(stream.locked, false);
});

test('exactly 8 MiB JSON remains usable across UTF-8 chunk boundaries', async () => {
  const bytes = new TextEncoder().encode('["é"]' + ' '.repeat(8 * 1024 * 1024 - 6));
  assert.equal(bytes.byteLength, 8 * 1024 * 1024);
  await withFetch(async () => new Response(new ReadableStream({
    start(controller) {
      controller.enqueue(bytes.subarray(0, 3)); // Splits the multibyte character.
      controller.enqueue(bytes.subarray(3));
      controller.close();
    },
  })), async () => assert.deepEqual(await loadSeries(), { ok: true, data: ['é'] }));
});

// Native wrappers add status/code for actionable UI recovery; legacy assertions above stay exact.
test('native library calls retain domain, encoded selection, pagination and false/null patches', async () => {
  const calls = [];
  const page = { items: [], total: 0, limit: 25, offset: 25 };
  await withFetch(async (path, options) => {
    calls.push([path, options.method, options.body ? JSON.parse(options.body) : undefined]);
    return json(page);
  }, async () => {
    assert.deepEqual(await listLibrary('tv', 25), { ok: true, data: page });
    await listLibrary('movies');
    await getLibrary('movies', 1);
    await lookupLibrary('tv', 'Show & year:2024');
    await addLibrary('tv', 101, '/tv', { monitored: false });
    await addLibrary('movies', 101, '/movies', { quality_profile_id: null });
    await updateLibrary('tv', 1, { monitored: false });
    await listEpisodes(1, 25);
    await monitorEpisode(1, false);
  });
  assert.deepEqual(calls, [
    ['/api/v1/tv/series?limit=25&offset=25', undefined, undefined],
    ['/api/v1/movies?limit=25&offset=0', undefined, undefined],
    ['/api/v1/movies/1', undefined, undefined],
    ['/api/v1/tv/series/lookup?term=Show+%26+year%3A2024', undefined, undefined],
    ['/api/v1/tv/series/lookup', 'POST', { tvdb_id: 101, path: '/tv', settings: { monitored: false } }],
    ['/api/v1/movies/lookup', 'POST', { tmdb_id: 101, path: '/movies', settings: { quality_profile_id: null } }],
    ['/api/v1/tv/series/1', 'PUT', { monitored: false }],
    ['/api/v1/episodes?series_id=1&limit=25&offset=25', undefined, undefined],
    ['/api/v1/episodes/1', 'PUT', { monitored: false }],
  ]);
});

test('native failures expose static HTTP code/status and preserve nullable success facts', async () => {
  await withFetch(async () => json({ error: { code: 'library_conflict', message: 'Conflict' } }, 409), async () => {
    assert.deepEqual(await addLibrary('movies', 1, '/movies'), { ok: false, error: 'Conflict', code: 'library_conflict', status: 409 });
  });
  const item = { id: 1, media_type: 'movies', year: null, is_available: null, statistics: { size_on_disk: null } };
  await withFetch(async () => json(item), async () => assert.deepEqual(await getLibrary('movies', 1), { ok: true, data: item }));
});

test('typed import execution never retries uncertain mutations and uses readback for recovery', async () => {
  const id = '0d3a11d1-4aba-4dd7-913d-d4b50a9065b3';
  const body = { target: { media_type: 'movie', id: 1 }, source: '/incoming/movie', destination: '/movies/movie', mode: 'copy' };
  const operation = { id, target: body.target, status: 'complete', message: 'Done' };
  const calls = [];
  await withFetch(async (path, options) => {
    calls.push([path, options.method, options.body]);
    if (path.endsWith('/execute')) throw new DOMException('Request timed out', 'TimeoutError');
    return json(operation);
  }, async () => {
    assert.equal((await previewManualImport(body)).ok, true);
    assert.deepEqual(await executeImport(id), { ok: false, error: 'hrrdarr took too long to answer.' });
    assert.deepEqual(await getImport(id), { ok: true, data: operation });
  });
  assert.deepEqual(calls, [
    ['/api/v1/imports', 'POST', JSON.stringify(body)],
    [`/api/v1/imports/${id}/execute`, 'POST', undefined],
    [`/api/v1/imports/${id}`, undefined, undefined],
  ]);
});

test('native invalid identities fail before fetch including operation path injection', async () => {
  let calls = 0;
  await withFetch(async () => { calls++; throw new Error('unexpected fetch'); }, async () => {
    for (const id of [0, -1, 1.5, Number.MAX_SAFE_INTEGER + 1, NaN]) {
      for (const run of [() => getLibrary('tv', id), () => addLibrary('movies', id, '/m'), () => updateLibrary('tv', id, {}), () => listEpisodes(id), () => monitorEpisode(id, false), () => previewManualImport({target:{media_type:'episode',id},source:'/s',destination:'/d',mode:'copy'})]) {
        assert.equal((await run()).ok, false);
      }
    }
    for (const id of ['', '../movie/1', 'uuid?execute=true']) {
      assert.equal((await getImport(id)).ok, false);
      assert.equal((await executeImport(id)).ok, false);
    }
  });
  assert.equal(calls, 0);
});

test('indexer options reject incomplete or wrong-scope readback and capture conflicts without replay', async () => {
  const options = {revision:3,minimum_age_minutes:1,retention_days:4,maximum_size_mib:512,
    prefer_indexer_flags:true,allow_hardcoded_subs:false,whitelisted_hardcoded_subs:'KORSUB'};
  await withFetch(async()=>json(options), async()=>{
    assert.equal((await getIndexerOptions('tv')).ok,false,'Movie options cannot be edited as TV settings');
    assert.deepEqual(await getIndexerOptions('movies'),{ok:true,data:options});
  });
  await withFetch(async()=>json({revision:1}),async()=>assert.equal((await getIndexerOptions('tv')).ok,false));
  await withFetch(async()=>json(options),async()=>assert.equal((await saveIndexerOptions('movies',options)).ok,false,'A stale response must not confirm the write'));
  let writes=0;
  await withFetch(async (path,init)=>{
    assert.equal(path,'/api/v1/movies/config/indexer');assert.equal(init.method,'PUT');
    assert.deepEqual(JSON.parse(init.body),options);writes++;
    return json({error:{code:'provider_revision_conflict',message:'Changed elsewhere'}},409);
  },async()=>{
    assert.deepEqual(await saveIndexerOptions('movies',options),{ok:false,status:409,code:'provider_revision_conflict',error:'Changed elsewhere'});
  });
  assert.equal(writes,1);
});

test('provider wrappers preserve full scopes and credential omission, replacement and clear', async () => {
  const id = '0d3a11d1-4aba-4dd7-913d-d4b50a9065b3';
  const settings = {implementation:'torznab',endpoint:'http://127.0.0.1:1/torznab',tv:{categories:[5030],anime_categories:[5070],anime_standard_format_search:true},movies:{categories:[2000],remove_year:true}};
  const base = {name:'Indexer',enabled:true,priority:1,settings};
  const calls=[];
  await withFetch(async (path, options) => {
    calls.push([path,options.method,options.body ? JSON.parse(options.body) : undefined]);
    return options.method==='DELETE' ? new Response(null,{status:204}) : json({id,revision:2,has_credentials:true});
  }, async () => {
    await listProviders(25); await getProviderSchema('movies','indexer'); await getProvider(id);
    await createProvider({...base,credentials:{kind:'api_key',api_key:'fixture-good'}});
    await updateProvider(id,{...base,revision:1});
    await updateProvider(id,{...base,revision:2,credentials:{kind:'indexer',api_key:'replacement',tv_parameters:[{name:'private',value:'kept'}],movie_parameters:[]}});
    await updateProvider(id,{...base,revision:3,credentials:null});
    await testProvider(id);
    assert.deepEqual(await deleteProvider(id,4),{ok:true,data:undefined});
    // Equal episode and movie IDs must select independent indexer tag scopes.
    await listProviders(0,{media_type:'episode',id:1});
    await listProviders(0,{media_type:'movie',id:1});
  });
  assert.equal(calls[9][0],'/api/v1/providers?limit=25&offset=0&media_type=tv&search_target_id=1');
  assert.equal(calls[10][0],'/api/v1/providers?limit=25&offset=0&media_type=movies&search_target_id=1');
  assert.equal(calls[0][0],'/api/v1/providers?limit=25&offset=25');
  assert.equal(calls[1][0],'/api/v1/providers/schema?media_type=movies&kind=indexer');
  assert.deepEqual(calls[3].slice(0,2),['/api/v1/providers','POST']);
  assert.equal(Object.hasOwn(calls[4][2],'credentials'),false);
  assert.deepEqual(calls[4][2].settings,settings);
  assert.deepEqual(calls[5][2].credentials.tv_parameters,[{name:'private',value:'kept'}]);
  assert.equal(calls[6][2].credentials,null);
  assert.deepEqual(calls[7],[`/api/v1/providers/${id}/test`,'POST',undefined]);
  assert.deepEqual(calls[8],[`/api/v1/providers/${id}?revision=4`,'DELETE',undefined]);
});

test('provider revision conflicts remain actionable and uncertain tests do not replay', async () => {
  const id='0d3a11d1-4aba-4dd7-913d-d4b50a9065b3';
  await withFetch(async()=>json({error:{code:'revision_conflict',message:'Configuration changed'}},409),async()=>{
    assert.deepEqual(await testProvider(id),{ok:false,error:'Configuration changed',status:409,code:'revision_conflict'});
  });
  let calls=0;
  await withFetch(async()=>{calls++;throw new DOMException('Timed out','TimeoutError');},async()=>{
    assert.deepEqual(await testProvider(id),{ok:false,error: 'hrrdarr took too long to answer.'});
  });
  assert.equal(calls,1);
  await withFetch(async()=>{throw new Error('unexpected fetch');},async()=>{
    assert.equal((await deleteProvider(id,0)).ok,false);
    assert.equal((await updateProvider(id,{revision:Number.MAX_SAFE_INTEGER+1})).ok,false);
    assert.equal((await getProvider('../providers')).ok,false);
    assert.equal((await testProvider('invalid')).ok,false);
  });
});


test('activity requests retain typed targets, schedule revisions and command-only actions', async () => {
  const id='0d3a11d1-4aba-4dd7-913d-d4b50a9065b3';
  const target={provider_id:id,media_type:'movies'};
  const command={name:'refresh_downloads',target,provider_revision:7,priority:'normal'};
  const schedule={target,provider_revision:7,revision:null,enabled:true,interval_seconds:60};
  const calls=[];
  await withFetch(async(path,options)=>{
    calls.push([path,options.method,options.body?JSON.parse(options.body):undefined]);
    return options.method==='DELETE'?new Response(null,{status:204}):json({id});
  },async()=>{
    await listCommands({media_type:'movies',status:'failed',offset:25,limit:25});
    await getCommand(id); await createCommand(command); await cancelCommand(id);
    assert.equal((await deleteCommand(id)).ok,true);
    await listRefreshSchedules(); await saveRefreshSchedule(schedule);
    await saveRefreshSchedule({...schedule,revision:3,enabled:false});
    assert.equal((await deleteRefreshSchedule({target,revision:4})).ok,true);
    await getQueueSnapshot(target,25);
  });
  assert.equal(calls[0][0],'/api/v1/commands?limit=25&offset=25&media_type=movies&status=failed');
  assert.deepEqual(calls[2],['/api/v1/commands','POST',command]);
  assert.deepEqual(calls[3],[`/api/v1/commands/${id}/cancel`,'POST',undefined]);
  assert.deepEqual(calls[4],[`/api/v1/commands/${id}`,'DELETE',undefined]);
  assert.deepEqual(calls[6],['/api/v1/download-refresh/schedules','PUT',schedule]);
  assert.equal(calls[7][2].revision,3);
  assert.deepEqual(calls[8],['/api/v1/download-refresh/schedules','DELETE',{target,revision:4}]);
  assert.equal(calls[9][0],`/api/v1/queue?provider_id=${id}&media_type=movies&limit=25&offset=25`);
  await withFetch(async()=>json({error:{code:'queue_snapshot_unavailable',message:'No observation'}},404),async()=>{
    assert.deepEqual(await getQueueSnapshot(target),{ok:false,error:'No observation',status:404,code:'queue_snapshot_unavailable'});
  });
});


test('library refresh cancellation addresses only the displayed pass', async () => {
  const id='0d3a11d1-4aba-4dd7-913d-d4b50a9065b3';
  const calls=[];
  await withFetch(async(path,options)=>{
    calls.push([path,options.method]);
    return options.method==='POST'?json(id):json([{run_id:id}]);
  },async()=>{
    const schedules=await listMetadataSchedules();
    assert.deepEqual(await cancelMetadataPass(schedules.data[0].run_id),{ok:true,data:id});
    assert.equal((await cancelMetadataPass('../elsewhere')).ok,false);
  });
  assert.deepEqual(calls,[['/api/v1/metadata-refresh/schedules',undefined],[`/api/v1/metadata-refresh/schedules/${id}/cancel`,'POST']]);
});

test('metadata refresh keeps equal TV/movie IDs distinct and never retries uncertain writes', async () => {
  const id='0d3a11d1-4aba-4dd7-913d-d4b50a9065b3';
  const targets=[{media_type:'tv',series_id:1},{media_type:'movies',movie_id:1}];
  const calls=[];
  await withFetch(async(path,options)=>{
    calls.push([path,options.method,options.body?JSON.parse(options.body):undefined]);
    return options.method==='DELETE'?new Response(null,{status:204}):json({id});
  },async()=>{
    for(const target of targets){await listMetadataCommands({...target,limit:25,offset:0});await createMetadataCommand({target,priority:'normal'});}
    await getMetadataCommand(id); await cancelMetadataCommand(id);
    assert.deepEqual(await deleteMetadataCommand(id),{ok:true,data:undefined});
  });
  assert.equal(calls[0][0],'/api/v1/metadata-refresh/commands?limit=25&offset=0&media_type=tv&series_id=1');
  assert.equal(calls[2][0],'/api/v1/metadata-refresh/commands?limit=25&offset=0&media_type=movies&movie_id=1');
  assert.deepEqual(calls[1][2],{target:targets[0],priority:'normal'});
  assert.deepEqual(calls[3][2],{target:targets[1],priority:'normal'});
  assert.deepEqual(calls[5],[`/api/v1/metadata-refresh/commands/${id}/cancel`,'POST',undefined]);
  let requests=0;
  await withFetch(async()=>{requests++;throw new DOMException('Timed out','TimeoutError');},async()=>{
    assert.deepEqual(await createMetadataCommand({target:targets[0],priority:'normal'}),{ok:false,error: 'hrrdarr took too long to answer.'});
  });
  assert.equal(requests,1);
  await withFetch(async()=>{throw new Error('must not fetch');},async()=>{
    assert.equal((await createMetadataCommand({target:{media_type:'movies',movie_id:0},priority:'normal'})).ok,false);
    assert.equal((await getMetadataCommand('../commands')).ok,false);
  });
});


test('blocklist preserves composite identities, scoped filters and explicit no-retry removals', async()=>{
  const tv={application:'sonarr',fingerprint:'a'.repeat(64),source_id:1};
  const movie={application:'radarr',fingerprint:'b'.repeat(64),source_id:1};
  const failed={receipt_id:'11111111-1111-4111-8111-111111111111'};
  const calls=[];
  await withFetch(async(path,options)=>{
    calls.push([path,options.method,options.body?JSON.parse(options.body):undefined]);
    return options.method==='DELETE'?new Response(null,{status:204}):json({items:[],total:0,limit:25,offset:0});
  },async()=>{
    await listBlocklist({media_type:'tv',series_ids:'1,2',protocols:'torrent',sort:'source_title',sort_direction:'asc',offset:25});
    assert.deepEqual(await deleteBlocklistEntry(tv),{ok:true,data:undefined});
    assert.deepEqual(await deleteBlocklistEntries({ids:[tv,movie]}),{ok:true,data:undefined});
    assert.deepEqual(await deleteBlocklistEntry(failed),{ok:true,data:undefined});
    assert.equal((await deleteBlocklistEntries({ids:[failed,failed]})).ok,false);
    assert.equal((await deleteBlocklistEntry({receipt_id:'../private'})).ok,false);
  });
  assert.equal(calls.length,4);
  assert.deepEqual(calls[3],[`/api/v1/blocklist/failures/${failed.receipt_id}`,'DELETE',undefined]);
  assert.equal(calls[0][0],'/api/v1/blocklist?limit=25&offset=25&media_type=tv&series_ids=1%2C2&protocols=torrent&sort=source_title&sort_direction=asc');
  assert.deepEqual(calls[1],[`/api/v1/blocklist/sonarr/${tv.fingerprint}/1`,'DELETE',undefined]);
  assert.deepEqual(calls[2],['/api/v1/blocklist/bulk','DELETE',{ids:[tv,movie]}]);
  let requests=0;
  await withFetch(async()=>{requests++;throw new DOMException('Timed out','TimeoutError');},async()=>{
    assert.deepEqual(await deleteBlocklistEntries({ids:[tv,movie]}),{ok:false,error: 'hrrdarr took too long to answer.'});
  });
  assert.equal(requests,1);
  await withFetch(async()=>{throw new Error('must not fetch');},async()=>{
    assert.equal((await deleteBlocklistEntry({...tv,fingerprint:'../private'})).ok,false);
    assert.equal((await deleteBlocklistEntries({ids:[tv,tv]})).ok,false);
    assert.equal((await deleteBlocklistEntries({ids:[]})).ok,false);
  });
});

 test('clear blocklist command wrappers preserve explicit domain and never retry mutations',async()=>{
 const id='12345678-1234-1234-1234-123456789012', calls=[];
 await withFetch(async(path,options)=>{calls.push([path,options.method,options.body?JSON.parse(options.body):undefined]);return options.method==='DELETE'?new Response(null,{status:204}):json({});},async()=>{
 await listBlocklistClearCommands({media_type:'movies',offset:25});
 await createBlocklistClearCommand({target:{media_type:'tv'},priority:'normal'});
 await getBlocklistClearCommand(id);await cancelBlocklistClearCommand(id);
 assert.deepEqual(await deleteBlocklistClearCommand(id),{ok:true,data:undefined});
 });
 assert.equal(calls[0][0],'/api/v1/blocklist/clear-commands?limit=25&offset=25&media_type=movies');
 assert.deepEqual(calls[1],['/api/v1/blocklist/clear-commands','POST',{target:{media_type:'tv'},priority:'normal'}]);
 assert.equal(calls[3][0],`/api/v1/blocklist/clear-commands/${id}/cancel`);
 let count=0;await withFetch(async()=>{count++;throw new DOMException('Timed out','TimeoutError');},async()=>{assert.equal((await createBlocklistClearCommand({target:{media_type:'movies'},priority:'normal'})).ok,false);});assert.equal(count,1);
 });

test('clear deadline exposes ambiguous server timeout for explicit readback',async()=>{
 let count=0;await withFetch(async()=>{count++;return json({error:{code:'blocklist_clear_timeout',message:'Command request timed out'}},503);},async()=>{
 const result=await createBlocklistClearCommand({target:{media_type:'tv'},priority:'normal'});assert.equal(result.ok,false);assert.equal(result.status,503);assert.equal(result.code,'blocklist_clear_timeout');
 });assert.equal(count,1);
});


test('release and RSS clients preserve explicit scopes, revisions, targets and unknown outcomes',async()=>{
  const provider='00000000-0000-0000-0000-000000000001',client='00000000-0000-0000-0000-000000000002';
  const seen=[];
  await withFetch(async(path,options)=>{seen.push([path,options.method,options.body?JSON.parse(options.body):null]);return json({});},async()=>{
    for(const domain of ['tv','movies']){
      await listQualityProfiles(domain,50);await getReleasePolicy(domain);
      await saveReleasePolicy(domain,{torrent_delay_minutes:60,usenet_delay_minutes:30,availability_delay_days:0});
      await searchReleases({provider_id:provider,provider_revision:3,target:{media_type:domain==='tv'?'episode':'movie',id:1},offset:25,query_index:1,limit:25});
      const target={media_type:domain,indexer_id:provider,indexer_revision:3,client_id:client,client_revision:4};
      await createRssCommand({target,priority:'normal'});await listRssCommands(domain,25);await listRssCandidates(domain,25);
      await saveRssSchedule({target,interval_seconds:900,enabled:false,revision:2});
    }
    await listRssSchedules();await cancelRssCommand(provider);
  });
  assert.ok(seen.some(([path])=>path==='/api/v1/movies/quality-profiles?limit=50&offset=50'));
  assert.deepEqual(seen.filter(([path])=>path==='/api/v1/release-search').map(([,method,body])=>[method,body.target,body.query_index,body.offset]),[['POST',{media_type:'episode',id:1},1,25],['POST',{media_type:'movie',id:1},1,25]]);
  assert.deepEqual(seen.filter(([path,method])=>path==='/api/v1/rss/commands'&&method==='POST').map(([, ,body])=>body.target.media_type),['tv','movies']);
  let calls=0;
  await withFetch(async()=>{calls++;throw new Error('lost response');},async()=>{
    const result=await createRssCommand({target:{media_type:'tv',indexer_id:provider,indexer_revision:3,client_id:client,client_revision:4},priority:'normal'});
    assert.equal(result.ok,false);assert.equal(result.status,undefined);
  });
  assert.equal(calls,1,'The client must not automatically repeat an uncertain RSS mutation');
});

test('RSS and search accept default or explicit intent and reject mixed or incomplete client authority',async()=>{
 const indexer_id='00000000-0000-0000-0000-000000000001',client_id='00000000-0000-0000-0000-000000000002';
 const seen=[];
 await withFetch(async(path,options)=>{seen.push([path,JSON.parse(options.body)]);return json({});},async()=>{
  for(const media_type of ['tv','movies'])for(const client_selection of [{kind:'default'},{kind:'explicit',provider_id:client_id,provider_revision:2}]){
   const source={media_type,indexer_id,indexer_revision:1,client_selection};
   assert.equal((await createRssCommand({target:source,priority:'normal'})).ok,true);
   assert.equal((await saveRssSchedule({target:source,interval_seconds:900,enabled:false})).ok,true);
   assert.equal((await createSearchCommand({...source,request_id:client_id,target:{media_type:media_type==='tv'?'episode':'movie',id:1},mode:'automatic',priority:'normal'})).ok,true);
  }
  const accepted=seen.length;
  for(const invalid of [{},{client_id},{client_revision:2},{client_selection:null},{client_selection:{kind:'other'}},{client_selection:{kind:'explicit',provider_id:client_id,provider_revision:0}},{client_selection:{kind:'default'},client_id},{client_selection:{kind:'default'},client_revision:2}]){
   const source={media_type:'tv',indexer_id,indexer_revision:1,...invalid};
   assert.equal((await createRssCommand({target:source,priority:'normal'})).ok,false);
   assert.equal((await saveRssSchedule({target:source,interval_seconds:900,enabled:false})).ok,false);
   assert.equal((await createSearchCommand({...source,request_id:client_id,target:{media_type:'episode',id:1},mode:'automatic',priority:'normal'})).ok,false);
  }
  assert.equal(seen.length,accepted,'Invalid authority never reaches the network');
 });
 assert.equal(seen.length,12);
 for(const [path,body] of seen){const source=path.startsWith('/api/v1/rss/')?body.target:body;assert.equal('client_id' in source,false);assert.ok(['default','explicit'].includes(source.client_selection.kind));}
});

test('processing policy and receipt requests retain domains, revisions and uncertain outcomes',async()=>{
  const provider='00000000-0000-0000-0000-000000000001',receipt='00000000-0000-0000-0000-000000000002';
  const seen=[];
  await withFetch(async(path,options)=>{seen.push([path,options.method,options.body?JSON.parse(options.body):null]);return json({});},async()=>{
    for(const media_type of ['tv','movies']){
      await getProcessingPolicy(provider,media_type);
      await saveProcessingPolicy(provider,media_type,{provider_revision:4,revision:2,enabled:true,mode:'copy'});
      await listDownloadProcessing(provider,media_type,25);
      await processDownloads({provider_id:provider,provider_revision:4,media_type,receipt_ids:[receipt]});
    }
    await cancelDownloadProcessing(receipt);
  });
  assert.deepEqual(seen.filter(([path,method])=>path.includes('/policies/')&&method==='PUT').map(([, ,body])=>body),Array(2).fill({provider_revision:4,revision:2,enabled:true,mode:'copy'}));
  assert.deepEqual(seen.filter(([path])=>path==='/api/v1/download-processing').map(([, ,body])=>body.media_type),['tv','movies']);
  assert.ok(seen.some(([path])=>path.includes('media_type=movies&limit=25&offset=25')));
  let calls=0;
  await withFetch(async()=>{calls++;throw new Error('lost response');},async()=>{
    const result=await processDownloads({provider_id:provider,provider_revision:4,media_type:'movies',receipt_ids:[receipt]});
    assert.equal(result.ok,false);assert.equal(result.status,undefined);
  });
  assert.equal(calls,1,'An uncertain import authorization must be read back, never automatically replayed');
});

test('search command requests preserve typed identities and result-only grab authority without replay',async()=>{
  const request_id='00000000-0000-0000-0000-000000000001',indexer_id='00000000-0000-0000-0000-000000000002',client_id='00000000-0000-0000-0000-000000000003';
  const seen=[];
  await withFetch(async(path,options)=>{seen.push([path,options.method,options.body?JSON.parse(options.body):null]);return json({});},async()=>{
    for(const media_type of ['episode','movie']){
      const target={media_type,id:1};
      await listSearchCommands(target,25);
      await createSearchCommand({request_id,mode:'automatic',target,indexer_id,indexer_revision:2,client_id,client_revision:3,priority:'normal'});
    }
    await getSearchCommand(request_id);await listSearchResults(request_id,25);await grabSearchResult(request_id);await cancelSearchCommand(request_id);
  });
  assert.deepEqual(seen.filter(([path,method])=>path==='/api/v1/search/commands'&&method==='POST').map(([, ,body])=>body.target),[{media_type:'episode',id:1},{media_type:'movie',id:1}]);
  assert.ok(seen.some(([path])=>path.includes('target_type=movie&target_id=1&limit=25&offset=25')));
  assert.deepEqual(seen.find(([path])=>path.endsWith('/grab')),[`/api/v1/search/results/${request_id}/grab`,'POST',{}],'Only a server-issued result identity authorizes selection; the client supplies no replacement URL or target');
  let calls=0;
  await withFetch(async()=>{calls++;throw new Error('accepted response lost');},async()=>{
    const response=await grabSearchResult(request_id);assert.equal(response.ok,false);assert.equal(response.status,undefined);
  });
  assert.equal(calls,1,'Unknown selection outcome requires explicit readback, never automatic replay');
});

test('naming config wrappers round-trip a full replacement for both domains', async () => {
  const tvConfig = { revision: 1, rename_enabled: false, replace_illegal_characters: true, colon_replacement: 'smart', custom_colon_replacement: null, standard_episode_format: null, daily_episode_format: null, anime_episode_format: null, series_folder_format: null, season_folder_format: null, specials_folder_format: null, multi_episode_style: null };
  const tvUpdate = { revision: 1, rename_enabled: true, replace_illegal_characters: true, colon_replacement: 'custom', custom_colon_replacement: '~', standard_episode_format: '{Series Title}', daily_episode_format: null, anime_episode_format: null, series_folder_format: null, season_folder_format: null, specials_folder_format: null, multi_episode_style: null };
  const movieConfig = { revision: 1, rename_enabled: false, replace_illegal_characters: true, colon_replacement: 'smart', custom_colon_replacement: null, standard_movie_format: null, movie_folder_format: null };
  const movieUpdate = { revision: 1, rename_enabled: true, replace_illegal_characters: true, colon_replacement: 'dash', custom_colon_replacement: null, standard_movie_format: '{Movie Title}', movie_folder_format: null };
  const calls = [];
  await withFetch(async (path, options) => {
    calls.push([path, options.method, options.body ? JSON.parse(options.body) : undefined]);
    return json(path.includes('/tv/') ? { ...tvUpdate, revision: 2 } : { ...movieUpdate, revision: 2 });
  }, async () => {
    assert.deepEqual(await updateTvNaming(tvUpdate), { ok: true, data: { ...tvUpdate, revision: 2 } });
    assert.deepEqual(await updateMovieNaming(movieUpdate), { ok: true, data: { ...movieUpdate, revision: 2 } });
  });
  assert.deepEqual(calls, [['/api/v1/tv/config/naming', 'PUT', tvUpdate], ['/api/v1/movies/config/naming', 'PUT', movieUpdate]]);
  assert.equal(Object.hasOwn(calls[0][2], 'daily_episode_format'), true);
  assert.equal(calls[0][2].daily_episode_format, null);
  await withFetch(async (path) => json(path.includes('/tv/') ? tvConfig : movieConfig), async () => {
    assert.deepEqual(await getTvNaming(), { ok: true, data: tvConfig });
    assert.deepEqual(await getMovieNaming(), { ok: true, data: movieConfig });
  });
});

test('naming revision conflicts surface the coded 409 and a bad revision never calls fetch', async () => {
  await withFetch(async () => json({ error: { code: 'naming_revision_conflict', message: 'Naming settings changed' } }, 409), async () => {
    const result = await updateTvNaming({ revision: 1, rename_enabled: false, replace_illegal_characters: true, colon_replacement: 'smart', custom_colon_replacement: null, standard_episode_format: null, daily_episode_format: null, anime_episode_format: null, series_folder_format: null, season_folder_format: null, specials_folder_format: null, multi_episode_style: null });
    assert.deepEqual(result, { ok: false, error: 'Naming settings changed', status: 409, code: 'naming_revision_conflict' });
  });
  await withFetch(async () => json({ error: { code: 'unknown_naming_token', message: 'Unknown token {Bogus} in standard_movie_format' } }, 400), async () => {
    const result = await updateMovieNaming({ revision: 1, rename_enabled: false, replace_illegal_characters: true, colon_replacement: 'smart', custom_colon_replacement: null, standard_movie_format: '{Bogus}', movie_folder_format: null });
    assert.deepEqual(result, { ok: false, error: 'Unknown token {Bogus} in standard_movie_format', status: 400, code: 'unknown_naming_token' });
  });
  let calls = 0;
  await withFetch(async () => { calls++; throw new Error('must not fetch'); }, async () => {
    for (const revision of [0, -1, 1.5, NaN, Number.MAX_SAFE_INTEGER + 1]) {
      assert.equal((await updateTvNaming({ revision, rename_enabled: false, replace_illegal_characters: true, colon_replacement: 'smart', custom_colon_replacement: null, standard_episode_format: null, daily_episode_format: null, anime_episode_format: null, series_folder_format: null, season_folder_format: null, specials_folder_format: null, multi_episode_style: null })).ok, false);
      assert.equal((await updateMovieNaming({ revision, rename_enabled: false, replace_illegal_characters: true, colon_replacement: 'smart', custom_colon_replacement: null, standard_movie_format: null, movie_folder_format: null })).ok, false);
    }
  });
  assert.equal(calls, 0);
});

test('naming examples query strings omit unset fields and never emit literal undefined/null', async () => {
  const calls = [];
  await withFetch(async (path) => { calls.push(path); return json({ standard_episode_format: 'Halcyon Vale - S03E07' }); }, async () => {
    await getTvNamingExamples();
    await getTvNamingExamples({ standard_episode_format: '{Series Title}' });
    await getTvNamingExamples({ colon_replacement: 'custom', custom_colon_replacement: '~', rename_enabled: false, replace_illegal_characters: true });
    await getMovieNamingExamples({ standard_movie_format: '{Movie Title}: {Release Year}' });
  });
  assert.equal(calls[0], '/api/v1/tv/config/naming/examples');
  assert.equal(calls[1], '/api/v1/tv/config/naming/examples?standard_episode_format=%7BSeries+Title%7D');
  assert.equal(calls[2], '/api/v1/tv/config/naming/examples?rename_enabled=false&replace_illegal_characters=true&colon_replacement=custom&custom_colon_replacement=%7E');
  assert.equal(calls[3], '/api/v1/movies/config/naming/examples?standard_movie_format=%7BMovie+Title%7D%3A+%7BRelease+Year%7D');
  for (const call of calls) { assert.doesNotMatch(call, /undefined/); assert.doesNotMatch(call, /=null(&|$)/); }
});

test('naming examples query builders allowlist domain-scoped fields and drop the rest', async () => {
  const calls = [];
  await withFetch(async (path) => { calls.push(path); return json({}); }, async () => {
    await getTvNamingExamples({ standard_movie_format: 'x', multi_episode_style: 1, revision: 2 });
    await getMovieNamingExamples({ standard_episode_format: 'x', multi_episode_style: 1, revision: 2 });
  });
  // TV multi-episode previews now consume this existing setting; movies still reject it.
  assert.deepEqual(calls, ['/api/v1/tv/config/naming/examples?multi_episode_style=1', '/api/v1/movies/config/naming/examples']);
});

test('multi-episode draft preview distinguishes cleared style from saved settings and preserves zero', async () => {
  const calls = [];
  await withFetch(async (path) => { calls.push(path); return json({}); }, async () => {
    await getTvNamingExamples({ multi_episode_draft: true, rename_enabled: true });
    await getTvNamingExamples({ multi_episode_draft: true, rename_enabled: false, multi_episode_style: 0 });
    await getTvNamingExamples({ multi_episode_draft: false });
  });
  assert.deepEqual(calls, [
    '/api/v1/tv/config/naming/examples?rename_enabled=true&multi_episode_draft=true',
    '/api/v1/tv/config/naming/examples?rename_enabled=false&multi_episode_style=0&multi_episode_draft=true',
    '/api/v1/tv/config/naming/examples?multi_episode_draft=false',
  ]);
});

const fileApi = await import('../src/lib/api.ts');
const metadataFile = (domain, id=1, owner=9) => ({id,path:'/file.mkv',relative_path:'file.mkv',quality:null,languages:null,size:null,date_added:null,release_group:null,indexer_flags:null,scene_name:null,media_info:null,custom_formats:null,custom_format_score:null,quality_cutoff_not_met:null,...(domain==='tv'?{series_id:owner,season_number:null,release_type:null}:{movie_id:owner,edition:null,original_file_path:null})});
const filePage = (items, total=items.length, offset=0) => ({items,total,offset,limit:25});
test('file transport scopes owners, preserves exact patch intentions and uses single atomic editor request',async()=>{
 for(const domain of ['tv','movies']) {
  const seen=[];
  const one=metadataFile(domain),two=metadataFile(domain,2);
  await withFetch(async(path,options)=>{
   seen.push({path,options});
   if(options.method==='PUT') return json(path.endsWith('/editor')?[one,two]:one);
   if(path.endsWith('/1')) return json(one);
   return json(filePage([one,two]));
  },async()=>{
   assert.equal((await fileApi.listMediaFiles(domain,9)).ok,true);
   assert.deepEqual(await fileApi.getMediaFile(domain,1),{ok:true,data:one});
   const patch={quality:{quality_id:7,revision:null},languages:[],release_group:'',indexer_flags:0};
   assert.equal((await fileApi.updateMediaFile(domain,1,patch)).ok,true);
   assert.equal((await fileApi.editMediaFiles(domain,[1,2],patch)).ok,true);
   assert.deepEqual(await fileApi.readMediaFiles(domain,9,[1,2]),{ok:true,data:[one,two]});
   assert.deepEqual(JSON.parse(seen[2].options.body),patch);
   assert.deepEqual(JSON.parse(seen[3].options.body),{...patch,file_ids:[1,2]});
  });
  assert.equal(seen[0].path,`/api/v1/${domain}/files?${domain==='tv'?'series_id':'movie_ids'}=9&limit=25&offset=0`);
  assert.equal(seen[2].options.method,'PUT');
  assert.equal(seen[3].path,`/api/v1/${domain}/files/editor`);
  assert.equal(seen[4].path,`/api/v1/${domain}/files?file_ids=1%2C2&limit=25&offset=0`);
 }
});
test('invalid file request identities, offsets and selections never reach transport',async()=>{
 await withFetch(async()=>{assert.fail('invalid file request reached fetch');},async()=>{
  for(const call of [()=>fileApi.listMediaFiles('tv',0),()=>fileApi.listMediaFiles('tv',1,-1),()=>fileApi.listMediaFiles('tv',1,4294967296),()=>fileApi.getMediaFile('other',1),()=>fileApi.getMediaFile('movies',NaN),()=>fileApi.updateMediaFile('tv',1,{}),()=>fileApi.editMediaFiles('tv',[1,1],{release_group:null}),()=>fileApi.readMediaFiles('tv',1,[]),()=>fileApi.readMediaFiles('movies',1,Array.from({length:26},(_,i)=>i+1))]) assert.equal((await call()).ok,false);
 });
});
test('file readback rejects missing, duplicate, foreign and malformed success responses',async()=>{
 const one=metadataFile('tv'),two=metadataFile('tv',2);
 for(const body of [filePage([one]),filePage([one,one]),filePage([one,{...two,series_id:10}]),filePage([one,metadataFile('movies',2)]),filePage([one,two],3),{...filePage([one,two]),offset:1},{...filePage([one,two]),limit:100},filePage([one,{...two,quality:{quality_id:7}}]),{items:[one,two]}]) {
  await withFetch(async()=>json(body),async()=>assert.equal((await fileApi.readMediaFiles('tv',9,[1,2])).ok,false));
 }
 await withFetch(async()=>json(filePage([metadataFile('movies')])),async()=>assert.equal((await fileApi.listMediaFiles('tv',9)).ok,false));
 await withFetch(async()=>json(two),async()=>assert.equal((await fileApi.updateMediaFile('tv',1,{release_group:null})).ok,false));
 await withFetch(async()=>json([one]),async()=>assert.equal((await fileApi.editMediaFiles('tv',[1,2],{release_group:null})).ok,false));
});
test('file writes retain structured errors and do not automatically retry lost responses',async()=>{
 for(const status of [404,409,500]) {
  await withFetch(async()=>json({error:{code:'file_conflict',message:'File changed'}},status),async()=>{
   assert.deepEqual(await fileApi.updateMediaFile('movies',1,{edition:null}),{ok:false,error:'File changed',code:'file_conflict',status});
  });
 }
 let requests=0;
 await withFetch(async()=>{requests++;throw new Error('Response lost');},async()=>{
  const result=await fileApi.editMediaFiles('tv',[1,2],{languages:null});
  assert.deepEqual(result,{ok:false,error:'The connection to hrrdarr was lost before it answered.'});
 });
 assert.equal(requests,1);
});

test('bulk file deletion waits one per-file transfer bound for every file in the batch', async () => {
  const { deleteMediaFile, deleteMediaFiles } = await import('../src/lib/api.ts');
  const original = AbortSignal.timeout;
  const timeouts = [];
  AbortSignal.timeout = ms => { timeouts.push(ms); return original.call(AbortSignal, ms); };
  try {
    await withFetch(async (path, options) => {
      const body = JSON.parse(options.body);
      return json(path.endsWith('/bulk')
        ? { deletions: body.file_ids.map(file_id => ({ file_id, media_type: 'tv' })) }
        : { file_id: 4, media_type: 'tv' });
    }, async () => {
      assert.equal((await deleteMediaFile('tv', 4, 'recycle')).ok, true);
      assert.equal((await deleteMediaFiles('tv', [1, 2, 3], 'recycle')).ok, true);
    });
  } finally { AbortSignal.timeout = original; }
  // Reasoning: the server copies cross-device files one at a time, each bounded at 30 min, so
  // a batch of three may legitimately run three bounds; one bound would abort a valid batch.
  assert.deepEqual(timeouts, [31 * 60 * 1000, 3 * 31 * 60 * 1000]);
});

test('a Discover add outlasts its metadata lookups and is sent once', async () => {
  const { applyDiscovery } = await import('../src/lib/api.ts');
  const original = AbortSignal.timeout;
  const timeouts = [];
  let requests = 0;
  AbortSignal.timeout = ms => { timeouts.push(ms); return original.call(AbortSignal, ms); };
  try {
    await withFetch(async () => { requests++; throw new Error('Response lost'); }, async () => {
      assert.equal((await applyDiscovery({ action: 'add', movies: [], revision: 1 })).ok, false);
    });
  } finally { AbortSignal.timeout = original; }
  // Reasoning: 25 movies take three lookups of at most 30 s each, plus the usual 10 s for the write.
  // A repeated POST could add the batch twice, so a lost answer must not cause one.
  assert.deepEqual(timeouts, [100_000]);
  assert.equal(requests, 1);
});

test('UI settings accept older responses and reject malformed locale, appearance and Calendar options', async () => {
  const view = {limit:25, layout:'table', sort:'title', descending:false, filters:[]};
  const legacy = {revision:2, library:{default_domain:'movies', tv:view, movies:view}};
  const current = {
    ...legacy,
    certification_country:'gb',
    color_impaired_domains:['tv','movies'],
    library:{
      ...legacy.library,
      theme:'dark',
      language:'is',
      header_color:'blue',
      movies:{
        ...view,
        display:{
          language:'is', locale:'en-GB', time_zone:'UTC', date_style:'short', time_style:'twenty_four',
          theme:'dark', columns:['year'], unmonitored:false, movie_runtime_format:'minutes',
        },
      },
    },
  };
  for (const value of [legacy,current]) {
    await withFetch(async () => json(value), async () => {
      assert.deepEqual(await getUiSettings(), {ok:true,data:value});
      assert.deepEqual(await saveUiSettings(value), {ok:true,data:value});
    });
  }
  for (const extra of [{certification_country:'xx'}, {certification_country:['gb']},
    {color_impaired_domains:'movies'}, {color_impaired_domains:['tv','tv']}, {color_impaired_domains:['series']},
    {library:{...legacy.library, header_color:'neon'}}, {library:{...legacy.library, theme:'sepia'}},
    {library:{...legacy.library, tv:{...view, display:{language:'en',locale:'en-US',time_zone:'UTC',date_style:'short',time_style:'twenty_four',theme:'light',columns:['year'],unmonitored:false,movie_runtime_format:'minutes'}}}}]) {
    await withFetch(async () => json({...legacy,...extra}), async () => {
      assert.equal((await getUiSettings()).ok, false);
      assert.equal((await saveUiSettings(current)).ok, false);
    });
  }
});

test('scene refresh is scoped to a series and sends the last schedule revision', async () => {
  const calls = [];
  const input = {tvdb_id: 101, enabled: false, revision: '0d3a11d1-4aba-4dd7-913d-d4b50a9065b3'};
  await withFetch(async (path, options) => {
    calls.push([path, options.method, options.body && JSON.parse(options.body)]);
    return json({series_id:7});
  }, async () => {
    assert.ok((await getSceneRefresh(7)).ok);
    assert.ok((await updateSceneRefresh(7, input)).ok);
    assert.equal((await getSceneRefresh(-1)).ok, false);
    assert.equal((await updateSceneRefresh(7, {...input, tvdb_id:0})).ok, false);
    // Disabled schedules also supply a revision, including the first enable.
    assert.equal((await updateSceneRefresh(7, {...input, enabled:true, revision:null})).ok, false);
    assert.equal((await updateSceneRefresh(7, {...input, revision:'not-a-uuid'})).ok, false);
  });
  assert.deepEqual(calls, [
    ['/api/v1/tv/scene-refresh/7', undefined, undefined],
    ['/api/v1/tv/scene-refresh/7', 'PUT', input],
  ]);
});
