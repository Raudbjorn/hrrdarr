import assert from 'node:assert/strict';
import {setImmediate as settle} from 'node:timers/promises';
import test from 'node:test';
import {enableInstalledSession,openHealthEvents} from '../src/lib/api.ts';
import {distinctTransitions,readHealthFrame,watchHealthEvents} from '../src/lib/health-stream.ts';

const event=sequence=>({event_id:'event-'+sequence,sequence,issue:{identity:{scope:'tv',check_key:'fixture'}}});
const page=(next,items=[],patch={})=>({
  oldest_retained_sequence:next?1:null,latest_sequence:next,
  next_cursor:next,gap:false,items,...patch
});
const frame=value=>'event: transitions\r\nid: '+value.next_cursor+'\r\ndata: '+JSON.stringify(value);
const headers={'Content-Type':'text/event-stream; charset=utf-8'};

test('bounded health replay detects gaps, rewinds restored databases and ignores repeated deliveries',()=>{
  assert.deepEqual(readHealthFrame(frame(page(0,[],{latest_sequence:null})),0),{cursor:0,changed:false,gap:false});
  const first=page(16,Array.from({length:16},(_,i)=>event(i+1)),{latest_sequence:40});
  assert.deepEqual(readHealthFrame(frame(first),0),{cursor:16,gap:false,changed:true});
  assert.deepEqual(readHealthFrame(frame(first),16),{cursor:16,gap:false,changed:false});
  assert.deepEqual(readHealthFrame(frame(page(17,[event(16),event(17)])),16),{cursor:17,gap:false,changed:true});
  assert.deepEqual(readHealthFrame(frame(page(21,[event(18),event(21)])),17),{cursor:21,gap:true,changed:true});
  const retained=page(45,[event(45)],{oldest_retained_sequence:45,gap:true});
  assert.deepEqual(readHealthFrame(frame(retained),17),{cursor:45,gap:true,changed:true});
  assert.deepEqual(readHealthFrame(frame(retained),45),{cursor:45,gap:false,changed:false});
  assert.deepEqual(readHealthFrame(frame(page(4,[],{gap:true})),45),{cursor:4,gap:true,changed:true});
  assert.deepEqual(readHealthFrame(frame(page(0,[],{gap:true,latest_sequence:null})),4),{cursor:0,gap:true,changed:true});
  const duplicate=page(3,[event(1),event(1),{...event(1),sequence:2},{...event(3),sequence:1},event(3)]);
  assert.deepEqual(distinctTransitions(duplicate).items,[event(1),event(3)]);
  for(const invalid of [null,{},page(1,[null]),page(1,[{sequence:1,event_id:'missing-issue'}])]){
    assert.equal(distinctTransitions(invalid),null);
  }
  for(const invalid of [
    '', 'event: transitions\nid: 1\ndata: {', frame(first).replace('id: 16','id: 40'),
    frame({next_cursor:0,gap:false,items:[]}),frame(page(0,[],{oldest_retained_sequence:1,latest_sequence:2})),
    frame(page(2,[event(1)])), frame(page(1,[event(1)],{latest_sequence:2**53})),
    frame(page(17,[...first.items,event(17)])),frame(page(2,[event(2)],{gap:'yes'})),
    frame(page(1,[event(1)],{message:'x'.repeat(1024*1024)}))
  ])assert.equal(readHealthFrame(invalid,0),null);
});

test('split SSE frames resume from the last complete cursor and trigger one readback on recovery',async t=>{
  t.mock.timers.enable({apis:['setTimeout']});
  const requests=[],states=[],reads=[];
  let stream;
  t.mock.method(globalThis,'fetch',async(url,options)=>{
    requests.push([url,options]);
    return new Response(new ReadableStream({start(controller){stream=controller;}}),{headers});
  });
  const stop=watchHealthEvents(3,s=>states.push(s),(...args)=>reads.push(args));
  t.after(stop);
  await settle();
  const packet=frame(page(4,[event(4)]))+'\r\n\r\n';
  const encode=s=>new TextEncoder().encode(s);
  stream.enqueue(encode(packet.slice(0,-1)));
  await settle();
  assert.deepEqual(states,['connecting']);
  stream.enqueue(encode('\n'+packet));
  await settle();
  assert.deepEqual(reads,[[4,false]]);
  assert.deepEqual(states,['connecting','live']);
  stream.enqueue(encode(frame(page(5,[event(5)]))));
  stream.error(new Error('controlled disconnect'));
  await settle();
  assert.equal(states.at(-1),'retrying');
  t.mock.timers.tick(1_000);
  await settle();
  assert.deepEqual(requests.map(([path])=>path),[
    '/api/v1/health/events?after_sequence=3','/api/v1/health/events?after_sequence=4'
  ]);
  stream.enqueue(encode(frame(page(4))+'\n\n'));
  await settle();
  assert.equal(states.at(-1),'live');
  assert.deepEqual(reads,[[4,false],[4,false]]);
  stop();
  assert.ok(requests.at(-1)[1].signal.aborted);
  t.mock.timers.tick(200_000);
  assert.equal(requests.length,2);
  assert.equal(states.at(-1),'live');
});

test('failed reconnects cannot postpone the strict 180 s stale deadline and a valid heartbeat clears it',async t=>{
  t.mock.timers.enable({apis:['setTimeout']});
  const states=[],reads=[];
  let offline=true;
  t.mock.method(globalThis,'fetch',async()=>offline?new Response('',{status:503}):
    new Response(new ReadableStream({start(controller){
      controller.enqueue(new TextEncoder().encode(frame(page(9))+'\n\n'));
    }}),{headers}));
  const stop=watchHealthEvents(9,s=>states.push(s),(...args)=>reads.push(args));
  t.after(stop);
  await settle();
  for(let second=1;second<=180;second++){
    t.mock.timers.tick(1000);
    await settle();
  }
  assert.deepEqual(states,['connecting','retrying']);
  t.mock.timers.tick(1);
  assert.equal(states.at(-1),'stale');
  offline=false;
  t.mock.timers.tick(30_000);
  await settle();
  assert.equal(states.at(-1),'live');
  assert.deepEqual(reads,[[9,false]]);
});

test('a silent stream times out, malformed frames cannot restore it, and a clean lease renews the cursor',async t=>{
  t.mock.timers.enable({apis:['setTimeout']});
  const states=[],reads=[],requests=[];
  t.mock.method(globalThis,'fetch',async(url,options)=>{
    requests.push(url);
    if(requests.length===1){
      return new Response(new ReadableStream({start(controller){
        options.signal.addEventListener('abort',()=>controller.error(new Error('closed after missing heartbeats')));
      }}),{headers});
    }
    if(requests.length===2)return new Response('event: transitions\nid: 88\ndata: {}\n\n',{headers});
    const value=requests.length===3?page(3,[event(3)]):page(3);
    return new Response(frame(value)+'\n\n',{headers});
  });
  const stop=watchHealthEvents(2,s=>states.push(s),(...args)=>reads.push(args));
  t.after(stop);
  await settle();
  t.mock.timers.tick(10_000);await settle();
  assert.deepEqual(states,['connecting','retrying']);
  t.mock.timers.tick(1_000);await settle();
  assert.deepEqual(states,['connecting','retrying']);
  t.mock.timers.tick(2_000);await settle();
  assert.equal(states.at(-1),'live');
  assert.deepEqual(reads,[[3,false]]);
  t.mock.timers.tick(1_000);await settle();
  assert.deepEqual(requests.map(url=>url.split('=').at(-1)),['2','2','2','3']);
  assert.deepEqual(reads,[[3,false]],'Normal lease renewal should not replay a previous change');
  stop();
  t.mock.timers.tick(200_000);await settle();
  assert.equal(requests.length,4);
});

test('installed stream uses the tab proof only in headers and preserves normal session expiry',async t=>{
  const calls=[];
  let expired=0;
  enableInstalledSession('owned-tab-proof',()=>expired++);
  t.mock.method(globalThis,'fetch',async(url,options)=>{
    calls.push({url,options});
    return new Response('',{status:401});
  });
  const signal=new AbortController().signal;
  for(const bad of [-1,1.5,Number.MAX_SAFE_INTEGER+1])assert.equal((await openHealthEvents(bad,signal)).ok,false);
  assert.equal(calls.length,0);
  assert.equal((await openHealthEvents(12,signal)).status,401);
  const {url,options}=calls[0];
  assert.equal(url,'/api/v1/health/events?after_sequence=12');
  assert.equal(options.headers.get('X-CSRF-Token'),'owned-tab-proof');
  assert.equal(options.headers.get('Accept'),'text/event-stream');
  assert.equal(options.mode,'same-origin');
  assert.equal(options.credentials,'same-origin');
  assert.equal(options.redirect,'error');
  assert.equal(options.cache,'no-store');
  assert.equal(expired,1);
  assert.equal((await openHealthEvents(12,signal)).status,401);
  assert.equal(calls.length,1);
});
