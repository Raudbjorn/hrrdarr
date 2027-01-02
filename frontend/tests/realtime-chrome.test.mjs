import assert from 'node:assert/strict';
import { test } from 'node:test';
import { CommandMessageStore } from '../src/lib/command-messages.ts';
import { ConfirmDialogController } from '../src/lib/confirm-dialog.ts';
import { classifyShortcut } from '../src/lib/shortcuts.ts';
import { computeReconnectDelay, extractPushEvent, parseSignalRFrames } from '../src/lib/signalr-protocol.ts';

test('hub bounds malformed input, ignores unrecognized channels and caps retry delay', () => {
  const invocation = name => ({type:1,target:'receiveMessage',arguments:[{name,body:{action:'sync'}}]});
  const frames = parseSignalRFrames('invalid\x1e{}\x1e' + JSON.stringify(invocation('QUEUE/status')) + '\x1e');
  assert.equal(frames.length,2);
  assert.equal(extractPushEvent(frames[1],'movies').topic,'queue/status');
  assert.equal(extractPushEvent(invocation('unknown'),'tv'),null);
  assert.deepEqual(parseSignalRFrames('x'.repeat(2**21)),[]);
  assert.equal(computeReconnectDelay(0),1000);
  assert.equal(computeReconnectDelay(100),30000);
  assert.equal(computeReconnectDelay(0,true),60000);
});

test('messages update in place, keep media scope, and bound active work', () => {
  const store = new CommandMessageStore();
  try {
    const resource = {id:1,name:'RefreshSeries',status:'started'};
    store.ingest('tv',resource);
    store.ingest('movies',{...resource,name:'RefreshMovie'});
    store.ingest('tv',{...resource,status:'completed'});
    assert.deepEqual(store.snapshot().items.map(m=>m.key).sort(),['movies:1','tv:1']);
    assert.equal(store.snapshot().items.find(m=>m.domain==='tv').tone,'completed');
    for(let id=2;id<10;id++) store.ingest('tv',{...resource,id});
    assert.equal(store.snapshot().items.length,5);
  } finally { store.clear(); }
});

test('queued confirmations do not share answers and unmount cancels pending requests', async () => {
  const dialog = new ConfirmDialogController();
  assert.equal(await dialog.request('No host'),false);
  const unsubscribe = dialog.subscribe(()=>{});
  const first = dialog.request('Delete?'), second = dialog.request('Continue?');
  const id = dialog.current().id;
  assert.equal(dialog.settle(id,true),true);
  assert.equal(dialog.settle(id,true),false);
  unsubscribe();
  dialog.clear();
  assert.deepEqual(await Promise.all([first,second]),[true,false]);
});

test('global shortcuts respect editing, disabled single keys and composition', () => {
  const context = {singleKeys:true,inEditable:false,onDetailPage:true,dialogOpen:false};
  assert.equal(classifyShortcut({key:'['},context),'detail-prev');
  assert.equal(classifyShortcut({key:']'},{...context,inEditable:true}),null);
  assert.equal(classifyShortcut({key:'s'},{...context,singleKeys:false}),null);
  assert.equal(classifyShortcut({key:'s',metaKey:true},{...context,inEditable:true}),'save');
  assert.equal(classifyShortcut({key:'s',isComposing:true},context),null);
});
