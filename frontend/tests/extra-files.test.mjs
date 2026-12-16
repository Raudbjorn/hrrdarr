import test from 'node:test';
import assert from 'node:assert/strict';
import { listExtraFiles } from '../src/lib/api.ts';

test('companion files use scoped library IDs and reject foreign or malformed responses', async t => {
  const original = globalThis.fetch;
  t.after(() => { globalThis.fetch = original; });
  const paths = [];
  const item = { kind:'subtitle', relative_path:'Season 1/Pilot.en.srt', extension:'.srt', size:0, language_tags:['en'] };
  const data = { media_type:'tv', owner_id:1, file_id:7, items:[item] };
  let payload = data;
  globalThis.fetch = async path => {
    paths.push(path);
    return Response.json(payload);
  };
  assert.equal((await listExtraFiles('tv', 1, 0)).ok, false);
  assert.deepEqual(paths, []);
  assert.deepEqual(await listExtraFiles('tv', 1, 7), { ok:true, data });
  assert.equal((await listExtraFiles('movies', 1, 7)).ok, false);
  assert.deepEqual(paths, ['/api/v1/tv/files/7/extras','/api/v1/movies/files/7/extras']);
  // iso_language_id accepts the zhtw alias, including a two-letter region.
  for (const tag of ['zhtw', 'zhtw-tw', 'pt-br']) {
    payload = {...data,items:[item,{...item,relative_path:`Pilot.${tag}.srt`,language_tags:[tag]}]};
    assert.deepEqual(await listExtraFiles('tv', 1, 7), {ok:true,data:payload});
  }
  for (const change of [{items:[{...item,language_tags:['abcd']}]},{items:[{...item,language_tags:['zhtw-abc']}]},{file_id:8},{owner_id:2},{items:null},{items:[item,item]},{items:[{...item,relative_path:'../Pilot.en.srt'}]},
      {items:[{...item,language_tags:[null]}]},{items:[{...item,kind:'video'}]},{items:[{...item,size:-1}]}]) {
    payload = {...data,...change};
    assert.equal((await listExtraFiles('tv', 1, 7)).ok,false);
  }
  payload = {...data, media_type:'movies',items:[]};
  assert.deepEqual(await listExtraFiles('movies', 1, 7), {ok:true,data:payload});
});
