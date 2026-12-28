import test from 'node:test';
import assert from 'node:assert/strict';
import {
  resolveScanTracking, createDownloadedScanCommand, listDownloadedScanCommands, getDownloadedScanCommand,
  listDownloadedScanChildren, cancelDownloadedScanCommand, resumeDownloadedScanChild,
} from '../src/lib/api.ts';

const id = 'c0000000-0000-4000-8000-000000000001';
const provider = 'd0000000-0000-4000-8000-000000000001';
const hash = 'ab'.repeat(20);
async function withFetch(fetch, run) {
  const original = globalThis.fetch;
  globalThis.fetch = fetch;
  try { await run(); } finally { globalThis.fetch = original; }
}
const response = (data, status = 200) => new Response(JSON.stringify(data), {status});

test('scan requests are domain scoped, keep the client UUID and never add a second POST', async () => {
  const calls = [];
  await withFetch(async (path, options) => {
    assert.ok(options.signal instanceof AbortSignal);
    calls.push({path, method: options.method, body: options.body && JSON.parse(options.body)});
    return response({items: [], total: 0, limit: 25, offset: 0});
  }, async () => {
    const input = {id, path: '/downloads/Harbor.S01E01.mkv', mode: 'auto', priority: 'normal'};
    assert.equal((await createDownloadedScanCommand('tv', input)).ok, true);
    assert.equal((await createDownloadedScanCommand('movies', {...input, tracked: {provider_id: provider, remote_id: hash}})).ok, true);
    assert.equal((await getDownloadedScanCommand('movies', id)).ok, true);
    assert.equal((await listDownloadedScanCommands('tv', {status: 'running', limit: 100, offset: 100000})).ok, true);
    assert.equal((await listDownloadedScanChildren('tv', id, {disposition: 'ready', limit: 5})).ok, true);
    assert.equal((await cancelDownloadedScanCommand('tv', id)).ok, true);
  });
  assert.deepEqual(calls, [
    {path: '/api/v1/tv/downloaded-scan-commands', method: 'POST', body: {id, path: '/downloads/Harbor.S01E01.mkv', mode: 'auto', priority: 'normal'}},
    {path: '/api/v1/movies/downloaded-scan-commands', method: 'POST', body: {id, path: '/downloads/Harbor.S01E01.mkv', mode: 'auto', priority: 'normal', tracked: {provider_id: provider, remote_id: hash}}},
    {path: `/api/v1/movies/downloaded-scan-commands/${id}`, method: undefined, body: undefined},
    {path: '/api/v1/tv/downloaded-scan-commands?status=running&limit=100&offset=100000', method: undefined, body: undefined},
    {path: `/api/v1/tv/downloaded-scan-commands/${id}/children?disposition=ready&limit=5`, method: undefined, body: undefined},
    {path: `/api/v1/tv/downloaded-scan-commands/${id}/cancel`, method: 'POST', body: undefined},
  ]);
});

test('invalid scan input never reaches the network', async () => {
  await withFetch(() => assert.fail('Invalid input reached fetch'), async () => {
    const good = {id, path: '/downloads/a.mkv', mode: 'auto', priority: 'normal'};
    const paths = ['', '/', 'relative.mkv', '/a/', '/a//b', '/a/./b', '/a/../b', '/a\0b', `/${'a'.repeat(4096)}`, '/ä'.repeat(2048)];
    for (const path of paths) assert.equal((await createDownloadedScanCommand('tv', {...good, path})).ok, false, JSON.stringify(path));
    for (const patch of [{id: 'not-a-uuid'}, {id: id.toUpperCase()}, {mode: 'hardlink'}, {priority: 'urgent'},
      {tracked: {provider_id: provider, remote_id: 'A'.repeat(40)}}, {tracked: {provider_id: 'nope', remote_id: hash}},
      {tracked: {provider_id: provider, remote_id: 'ab'}}]) {
      assert.equal((await createDownloadedScanCommand('tv', {...good, ...patch})).ok, false, JSON.stringify(patch));
    }
    assert.equal((await createDownloadedScanCommand('shows', good)).ok, false);
    for (const bad of ['', '../x', id.toUpperCase(), 'not-a-uuid']) {
      assert.equal((await getDownloadedScanCommand('tv', bad)).ok, false);
      assert.equal((await cancelDownloadedScanCommand('tv', bad)).ok, false);
      assert.equal((await listDownloadedScanChildren('tv', bad)).ok, false);
    }
    for (const query of [{limit: 0}, {limit: 101}, {limit: 1.5}, {offset: -1}, {offset: 100001}]) {
      assert.equal((await listDownloadedScanCommands('tv', query)).ok, false, JSON.stringify(query));
      assert.equal((await listDownloadedScanChildren('tv', id, query)).ok, false, JSON.stringify(query));
    }
  });
});

test('lost admission and cancel responses are returned without automatic resubmission', async () => {
  const input = {id, path: '/downloads/a.mkv', mode: 'copy', priority: 'high'};
  for (const invoke of [() => createDownloadedScanCommand('tv', input), () => cancelDownloadedScanCommand('tv', id)]) {
    let calls = 0;
    await withFetch(async () => { calls++; throw new Error('Response lost'); }, async () => {
      assert.deepEqual(await invoke(), {ok: false, error: 'The connection to hrrdarr was lost before it answered.'});
    });
    assert.equal(calls, 1);
  }
});

test('native conflicts keep their static code and HTTP status for explicit readback', async () => {
  await withFetch(async () => response({error: {code: 'downloaded_scan_conflict', message: 'downloaded_scan_conflict'}}, 409), async () => {
    assert.deepEqual(await createDownloadedScanCommand('tv', {id, path: '/downloads/a.mkv', mode: 'auto', priority: 'normal'}), {
      ok: false, status: 409, code: 'downloaded_scan_conflict', error: 'downloaded_scan_conflict',
    });
  });
});

test('child resume names the exact operation and generation and is never retried', async () => {
  const child = 'e0000000-0000-4000-8000-000000000001';
  const operation = 'f0000000-0000-4000-8000-000000000001';
  const body = {operation_id: operation, inventory_revision: 1, expected_resume_generation: 0};
  const calls = [];
  await withFetch(async (path, options) => {
    calls.push({path, method: options.method, body: JSON.parse(options.body)});
    return response({id: child, resume_generation: 1, resume_requested: true});
  }, async () => {
    assert.equal((await resumeDownloadedScanChild('movies', id, child, body)).ok, true);
  });
  assert.deepEqual(calls, [{path: `/api/v1/movies/downloaded-scan-commands/${id}/children/${child}/resume`, method: 'POST', body}]);
  await withFetch(() => assert.fail('Invalid resume reached fetch'), async () => {
    for (const [domain, command, target, patch] of [
      ['shows', id, child, {}], ['tv', 'bad', child, {}], ['tv', id, child.toUpperCase(), {}],
      ['tv', id, child, {operation_id: 'nope'}], ['tv', id, child, {inventory_revision: 2}],
      ['tv', id, child, {expected_resume_generation: -1}], ['tv', id, child, {expected_resume_generation: 1.5}],
    ]) {
      assert.equal((await resumeDownloadedScanChild(domain, command, target, {...body, ...patch})).ok, false, JSON.stringify(patch));
    }
  });
  let attempts = 0;
  await withFetch(async () => { attempts++; throw new Error('Response lost'); }, async () => {
    assert.deepEqual(await resumeDownloadedScanChild('tv', id, child, body), {ok: false, error: 'The connection to hrrdarr was lost before it answered.'});
  });
  assert.equal(attempts, 1);
});

test('Usenet scan IDs use the selected provider before journaling and never digest a saved hash twice', async () => {
  const calls=[];
  await withFetch(async (path,options)=>{
    const body=JSON.parse(options.body);
    calls.push([path,options.method,body.remote_id]);
    return response({provider_id:body.remote_id==='99'?id:body.provider_id,remote_id:hash});
  },async ()=>{
    for(const [client,native] of [['sabnzbd','SABnzbd_nzo_hhh1'],['nzbget','123']]){
      assert.deepEqual(await resolveScanTracking(provider,native,client),{ok:true,data:hash});
      assert.deepEqual(await resolveScanTracking(provider,hash,client),{ok:true,data:hash});
    }
    for(const [client,invalid] of [['sabnzbd','bad id'],['sabnzbd','a'.repeat(129)],['nzbget','0'],['nzbget','2147483648'],['nzbget','99'],['qbittorrent','123']])
      assert.equal((await resolveScanTracking(provider,invalid,client)).ok,false);
  });
  assert.deepEqual(calls,['SABnzbd_nzo_hhh1','123','99'].map(native=>['/api/v1/downloaded-scan-tracking','POST',native]));
});
