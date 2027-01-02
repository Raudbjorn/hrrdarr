import type { UnifiedQueueSort } from './queue-options';
import type { MediaDomain } from './api.generated';

export const MAX_VIEW_NAMES = 32;
export const MAX_VIEW_BYTES = 65536;
export type NamedView<T> = {name:string; options:T};
type Decoder<T> = (value:unknown) => T | null;

// Scope is recorded in the payload as well as the key, so a pasted movie view
// cannot become a TV query even if all its fields happen to be valid there.
export function viewName(raw:unknown): string | null {
  if(typeof raw !== 'string' || /[\u0000-\u001f\u007f-\u009f]/.test(raw))return null;
  const name = raw.trim().normalize('NFC');
  return name.length && name.length <= 64 ? name : null;
}

export function readViews<T>(raw:string|null, scope:string, decode:Decoder<T>):NamedView<T>[]|null {
  if(raw===null)return [];
  if(raw.length>MAX_VIEW_BYTES || new TextEncoder().encode(raw).length>MAX_VIEW_BYTES)return null;
  let saved;
  try {saved=JSON.parse(raw);} catch {return null;}
  if(saved?.scope!==scope || !Array.isArray(saved.views) || saved.views.length>MAX_VIEW_NAMES)return null;
  const names=new Set<string>(), result:NamedView<T>[]=[];
  for(const row of saved.views){
    const name=viewName(row?.name);
    if(!name || names.has(name.toLowerCase()))return null;
    const options=decode(row.options);
    if(!options)return null;
    names.add(name.toLowerCase());
    result.push({name,options});
  }
  return result.sort((a,b)=>a.name.localeCompare(b.name));
}

export type QueueView={media:MediaDomain|'';search:string;sort:UnifiedQueueSort;descending:boolean};
export function savedQueueView(value:unknown, media:QueueView['media']):QueueView|null {
  const row=value as Partial<QueueView>|null;
  if(!row || row.media!==media || !['name','progress','status','domain','client','protocol','eta','size','observed'].includes(row.sort??'') ||
     typeof row.descending!=='boolean' || typeof row.search!=='string' || row.search.length>120 ||
     /[\u0000-\u001f\u007f-\u009f]/.test(row.search))return null;
  return {media,search:row.search.trim(),sort:row.sort!,descending:row.descending};
}

// One bounded server read captures every requested ID in a single transaction.
// Reject changed results, wrong domains, missing pages and duplicate identities.
type Page<T>={items:T[];offset:number;total:number;limit:number};
export function completeSelection<T>(
  visible:Page<T>, full:Page<T>, cap:number, identity:(item:T)=>number|undefined,
):number[]|null {
  if(!full || !Array.isArray(full.items) || full.offset!==0 || full.total!==visible.total ||
     ![full.limit,visible.limit,visible.offset].every(Number.isSafeInteger) ||
     full.total>cap || full.total<1 || full.items.length!==full.total || full.limit<full.total ||
     !visible.items.length || visible.offset<0 ||
     visible.items.length!==Math.min(visible.limit,full.total-visible.offset))return null;
  const ids:number[]=[];
  for(const row of full.items){
    const id=identity(row);
    if(id===undefined || !Number.isSafeInteger(id) || id<=0)return null;
    ids.push(id);
  }
  if(new Set(ids).size!==ids.length ||
      !visible.items.every((item,i)=>identity(item)===ids[visible.offset+i]))return null;
  return ids;
}
