import test from 'node:test';
import assert from 'node:assert/strict';
import {resource} from './file-metadata-draft.test.mjs';
import {selectionRename, prepareDeletion, deleteSelection} from '../src/lib/library-files.ts';
import {queueSeriesFileDeletion} from '../src/lib/api.ts';

test('queued deletion submits only the explicitly selected series in one request', async t => {
  const writes = [];
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    writes.push([path, options.method, JSON.parse(options.body)]);
    return Response.json([{series_id:8},{series_id:2}], {status:202});
  });
  for (const series_ids of [[], [2,2], [8,0], Array.from({length:201}, (_,i)=>i+1)]) {
    assert.equal((await queueSeriesFileDeletion({series_ids})).ok, false);
  }
  assert.ok((await queueSeriesFileDeletion({series_ids:[8,2]})).ok);
  assert.deepEqual(writes, [['/api/v1/tv/series-file-delete-commands','POST',{series_ids:[8,2]}]]);
});

for (const domain of ['tv', 'movies']) {
  test(`${domain} selection targets whole titles, not folders or individual file IDs`, () => {
    const ids = [8, 2];
    assert.deepEqual(selectionRename(domain, ids), {
      name: domain === 'tv' ? 'rename_series' : 'rename_movie', priority: 'normal',
      target: {media_type: domain, series_ids: domain === 'tv' ? ids : [], movie_ids: domain === 'movies' ? ids : [], file_ids: []}
    });
  });
  test(`${domain} prepares every page before deleting only confirmed files`, async t => {
    const writes = [];
    t.mock.method(globalThis, 'fetch', async (path, options) => {
      if (options.method === 'DELETE') {
        const {file_ids, mode} = JSON.parse(options.body);
        writes.push({path, file_ids, mode});
        return Response.json({deletions:file_ids.map(file_id => ({file_id,media_type:domain,effect:'recycled'}))});
      }
      if (path.endsWith('/recycle-bin')) return Response.json({media_type:domain,path:'/bin',cleanup_days:5});
      const query = new URL(path,'http://localhost').searchParams;
      const owner = Number(query.get(domain === 'tv' ? 'series_id' : 'movie_ids'));
      const offset = Number(query.get('offset')), total = owner === 8 ? 50 : 1;
      const items = Array.from({length:Math.min(25,total-offset)}, (_,i) => resource(domain,owner === 8 ? offset+i+1 : 77,owner));
      return Response.json({items,total,offset,limit:25});
    });
    const result = await prepareDeletion(domain,[8,2],()=>true);
    assert.ok(result.ok);
    assert.deepEqual(writes,[]);
    const deleted = await deleteSelection(result.data,()=>true);
    assert.ok(deleted.ok);
    const path = `/api/v1/${domain}/files/bulk`;
    assert.deepEqual(writes,[{path,file_ids:Array.from({length:50},(_,i)=>i+1),mode:'recycle'},{path,file_ids:[77],mode:'recycle'}]);
  });
}

test('a file belonging to another title prevents confirmation',async t => {
  t.mock.method(globalThis,'fetch',async () => Response.json({items:[resource('tv',1,3)],offset:0,total:1,limit:25}));
  assert.equal((await prepareDeletion('tv',[2],()=>true)).ok,false);
});
