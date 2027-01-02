import test from 'node:test';
import assert from 'node:assert/strict';
import {completeSelection, MAX_VIEW_NAMES, readViews, savedQueueView, viewName} from '../src/lib/saved-views.ts';
import {savedWantedOptions,defaultOptions} from '../src/lib/wanted-view.ts';
import {emptyHistoryForm,savedHistoryView,buildHistoryQuery} from '../src/lib/history-view.ts';

test('named filters validate list ownership, names and bounded storage before applying',()=>{
  const scope='wanted.movies.missing';
  const options={...defaultOptions('movies'),availability:'available',offset:50,selection:[1],request_id:'ignored'};
  const decode=value=>savedWantedOptions(JSON.stringify(value)??'','movies','missing');
  const raw=names=>JSON.stringify({scope,views:names.map(name=>({name,options}))});
  const names=raw(['Year','  Available  ']);
  assert.deepEqual(readViews(names,scope,decode),['Available','Year'].map(name=>({
    name,options:{...defaultOptions('movies'),availability:'available'}
  })));
  for(const foreign of ['wanted.movies.cutoff','wanted.tv.missing','queue.movies','history.all']){
    assert.equal(readViews(names,foreign,decode),null);
  }
  assert.equal(readViews(null,scope,decode).length,0);
  for(const invalid of ['{','null','{}',raw(['Same',' same ']),raw(['']),raw(['\tbroken']),raw(['x'.repeat(65)]),
      raw(Array.from({length:MAX_VIEW_NAMES+1},(_,i)=>String(i))),raw(['e\u0301','é']),' '.repeat(65537)]){
    assert.equal(readViews(invalid,scope,decode),null);
  }
  assert.equal(viewName('  Þættir  '),'Þættir');
});

test('saved History views validate exact snapshot facts and reapply from the first page',()=>{
  const raw={...emptyHistoryForm(),mediaType:'tv',origin:'source_snapshot',sourceEvent:'file_renamed',
    qualityId:'7',languageId:'2',limit:'25',offset:'50',order:'oldest',unknown:true};
  const saved=savedHistoryView(raw,'tv');
  assert.equal(saved.offset,'0');
  assert.equal(Object.hasOwn(saved,'unknown'),false);
  assert.deepEqual(buildHistoryQuery(saved).query,{
    media_type:'tv',origin:'source_snapshot',source_event:'file_renamed',quality_id:7,language_id:2,
    limit:25,offset:0,oldest_first:true,
  });
  assert.equal(savedHistoryView(raw,'movies'),null);
  for(const patch of [{order:'wrong'},{origin:'native_import'},{origin:'other'},{sourceEvent:'constructor'},
          {sourceEvent:'bad'},{qualityId:'2a'},{languageId:'-1'},{movieId:'42'},{seriesId:{}},{limit:'101'}]){
    assert.equal(savedHistoryView({...raw,...patch},'tv'),null);
  }
});

test('queue views whitelist filters without carrying observations or control instructions',()=>{
  const clean={media:'tv',search:'Example',sort:'progress',descending:true};
  assert.deepEqual(savedQueueView({...clean,offset:500,command:'remove',search:' Example '},'tv'),clean);
  assert.equal(savedQueueView(clean,'movies'),null);
  for (const sort of ['domain', 'client', 'protocol', 'eta', 'size', 'observed']) {
    const unified = {...clean, sort};
    assert.deepEqual(savedQueueView(unified, 'tv'), unified);
  }
  for(const patch of [{search:'x'.repeat(121)},{search:'\u0000'},{sort:'invalid'},{descending:1}]){
    assert.equal(savedQueueView({...clean,...patch},'tv'),null);
  }
});

test('a bulk selection must include every ID, the visible page and the right domain',()=>{
  const item=id=>({id,media_type:'tv'});
  const full={items:[1,2,3,4].map(item),limit:100,total:4,offset:0};
  const page={items:[3,4].map(item),limit:2,total:4,offset:2};
  const id=row=>row?.media_type==='tv'?row.id:undefined;
  assert.deepEqual(completeSelection(page,full,100,id),[1,2,3,4]);
  assert.equal(completeSelection(page,full,3,id),null);
  assert.equal(completeSelection({...page,items:[item(3)]},full,100,id),null);
  assert.equal(completeSelection(page,{...full,limit:undefined},100,id),null);
  for(const patch of [{items:[1,1,3,4].map(item)},{items:[1,2,4,3].map(item)},
    {items:[1,2,3].map(item)},{items:[0,2,3,4].map(item)},{items:[{id:1,media_type:'movies'},...full.items.slice(1)]},
    {total:5},{offset:1},{limit:2}]){
    assert.equal(completeSelection(page,{...full,...patch},100,id),null);
  }
});
