import {openHealthEvents} from './api.ts';
import type {HealthTransitions} from './api.generated';

export type HealthStreamStatus = 'connecting' | 'live' | 'retrying' | 'stale';
const MAX_PAGE_ITEMS = 16;
const MAX_FRAME_CHARS = 1024 * 1024 + 128; // Native 1 MiB JSON limit plus SSE fields.
const IDLE_MS = 10_000; // Five missed two-second heartbeats.
const STALE_AFTER_MS = 180_000;
const FIRST_RETRY_MS = 1_000;
const MAX_RETRY_MS = 30_000;

const sequence = (n:number) => Number.isSafeInteger(n) && n >= 0;
function validPage(page:HealthTransitions) {
  if (!page || !sequence(page.next_cursor) || typeof page.gap!=='boolean' ||
      !Array.isArray(page.items) || page.items.length>MAX_PAGE_ITEMS) return false;
  const {oldest_retained_sequence:oldest,latest_sequence:latest}=page;
  if (oldest===null && latest===null) return page.items.length===0;
  return oldest!==null && latest!==null && sequence(oldest) && sequence(latest) && oldest>0 && oldest<=latest &&
    page.items.every(event=>event && typeof event.event_id==='string' && event.event_id.length>0 &&
      sequence(event.sequence) && event.sequence>=oldest && event.sequence<=latest && event.sequence<=page.next_cursor);
}

// Keep the displayed diagnostic page separate from the stream's resume cursor.
// Neither replay nor a subsequent poll should append another copy of an event.
export function distinctTransitions(page:HealthTransitions):HealthTransitions|null {
  if (!validPage(page) || page.items.some(event=>!event.issue?.identity)) return null;
  const ids = new Set<string>(), sequences = new Set<number>();
  const items = page.items.filter(event => {
    if (ids.has(event.event_id) || sequences.has(event.sequence)) return false;
    ids.add(event.event_id);
    sequences.add(event.sequence);
    return true;
  });
  return {...page,items};
}

type Replay = {cursor:number; gap:boolean; changed:boolean};

// Only a complete, cursor-consistent transitions frame can advance replay or
// restore the live indicator. Snapshots remain authoritative for issue state.
export function readHealthFrame(frame:string, after:number):Replay|null {
  if (frame.length > MAX_FRAME_CHARS) return null;
  const lines = frame.split(/\r?\n/);
  const field = (key:string) => lines.find(line=>line.startsWith(key+':'))?.slice(key.length+1).trimStart();
  if (field('event') !== 'transitions') return null;
  const data = field('data');
  if (!data) return null;
  let page:HealthTransitions;
  try { page=JSON.parse(data); } catch { return null; }
  if (!validPage(page) || String(page.next_cursor)!==field('id')) return null;
  const latest=page.latest_sequence??0;
  if (page.next_cursor>latest || (!page.items.length && page.next_cursor!==latest)) return null;
  // A restored database can legitimately be behind the last witnessed event.
  if (page.gap && latest<after && page.next_cursor===latest && !page.items.length) {
    return {cursor:latest,gap:true,changed:true};
  }
  let cursor=after, gap=false;
  for (const event of page.items) {
    if (event.sequence<=cursor) continue; // Repeated or overlapping replay page.
    if (event.sequence!==cursor+1) gap=true;
    cursor=event.sequence;
  }
  if (cursor!==Math.max(after,page.next_cursor) || (!page.items.length && page.next_cursor!==after)) return null;
  return {cursor,gap:gap || (page.gap && cursor>after),changed:cursor>after};
}

export function watchHealthEvents(
  after:number,
  status:(state:HealthStreamStatus)=>void,
  invalidate:(cursor:number,gap:boolean)=>void,
) {
  let stopped=false, retryMs=FIRST_RETRY_MS;
  let retryTimer:ReturnType<typeof setTimeout>|undefined, staleTimer:ReturnType<typeof setTimeout>|undefined;
  let controller:AbortController;
  async function connect() {
    controller=new AbortController();
    const signal=controller.signal;
    let idle=setTimeout(()=>controller.abort(),IDLE_MS);
    let reader:ReadableStreamDefaultReader<Uint8Array>|undefined;
    let received=false, normalEnd=false;
    try {
      const result=await openHealthEvents(after,signal);
      if (!result.ok || signal.aborted) return;
      const response=result.data;
      reader=response.body?.getReader();
      if (!response.ok || !reader || response.headers.get('content-type')?.split(';')[0].trim()!=='text/event-stream') return;
      const decoder=new TextDecoder('utf-8',{fatal:true});
      let buffer='';
      while (!signal.aborted) {
        const chunk=await reader.read();
        if (signal.aborted) return;
        if (chunk.done) {
          // The server periodically closes a complete stream to recheck auth.
          normalEnd=received && !buffer;
          return;
        }
        buffer+=decoder.decode(chunk.value,{stream:true});
        let boundary:RegExpExecArray|null;
        while ((boundary=/\r?\n\r?\n/.exec(buffer))) {
          if (boundary.index>MAX_FRAME_CHARS) return;
          const frame=buffer.slice(0,boundary.index);
          buffer=buffer.slice(boundary.index+boundary[0].length);
          if (!frame || frame.split(/\r?\n/).every(line=>line.startsWith(':'))) continue;
          const replay=readHealthFrame(frame,after);
          if (!replay) return;
          clearTimeout(idle);
          idle=setTimeout(()=>controller.abort(),IDLE_MS);
          const recovering=staleTimer!==undefined;
          clearTimeout(staleTimer);
          staleTimer=undefined;
          retryMs=FIRST_RETRY_MS;
          if (!received) status('live');
          received=true;
          after=replay.cursor;
          if (recovering || replay.changed) invalidate(after,replay.gap);
        }
        if (buffer.length>MAX_FRAME_CHARS) return;
      }
    } catch {
      // Network errors and interrupted reads share the same bounded retry path.
    } finally {
      clearTimeout(idle);
      controller.abort();
      reader?.releaseLock();
      if (!stopped) {
        if (!normalEnd && staleTimer===undefined) {
          status('retrying');
          staleTimer=setTimeout(()=>status('stale'),STALE_AFTER_MS+1);
        }
        retryTimer=setTimeout(connect,retryMs);
        retryMs=Math.min(MAX_RETRY_MS,retryMs*2);
      }
    }
  }
  status('connecting');
  void connect();
  return ()=>{
    stopped=true;
    clearTimeout(retryTimer);
    clearTimeout(staleTimer);
    controller.abort();
  };
}
