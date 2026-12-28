import type {MediaDomain,MovieReleaseProfileInput,TvReleaseProfileInput,ReleaseProfile,ReleaseProfileIndexer,Provider,Tag} from './api.generated';
import {isIndexer,indexerScope} from './provider-draft.ts';
export type Input=MovieReleaseProfileInput|TvReleaseProfileInput;
/** `blankName` is what an empty name field saves: null, or '' where the saved profile already had that. */
export type Draft={domain:MediaDomain;value:Input;name:string;blankName:null|'';grace:string};
export type TermList='required'|'ignored';
export type TermProblem={list:TermList;index:number;message:string};
export const eligible=(p:Provider,d:MediaDomain)=>isIndexer(p)&&indexerScope(p,d)!==null;
export const referenceKey=(r:ReleaseProfileIndexer)=>r.kind==='provider'?`provider:${r.id}`:`source:${r.application}:${r.fingerprint}:${r.source_id}`;
export function fromInput(domain:MediaDomain,input:Input|ReleaseProfile):Draft {
 const v:Input={name:input.name,enabled:input.enabled,required:[...input.required],ignored:[...input.ignored],tag_ids:[...input.tag_ids],indexers:input.indexers.map(r=>({...r}))};
 if(domain==='tv'&&'excluded_tag_ids' in input)Object.assign(v,{excluded_tag_ids:[...input.excluded_tag_ids],air_date_restriction:input.air_date_restriction,air_date_grace_period_days:input.air_date_grace_period_days,allow_season_pack_without_all_episodes_aired:input.allow_season_pack_without_all_episodes_aired});
 return {domain,value:v,name:input.name??'',blankName:input.name===''?'':null,grace:'air_date_grace_period_days' in input?String(input.air_date_grace_period_days):'0'};
}
export function toInput(d:Draft):Input {const v=fromInput(d.domain,d.value).value;v.name=d.name===''?d.blankName:d.name;if('air_date_grace_period_days' in v)v.air_date_grace_period_days=Number(d.grace);return v;}
const bytes=(s:string)=>new TextEncoder().encode(s).length;
/** The first term the server would refuse without compiling it. */
export function termProblem(d:Draft):TermProblem|null {
 for(const list of ['required','ignored'] as const)for(const [index,term] of d.value[list].entries()){
  const at=`${list==='required'?'Required':'Ignored'} term ${index+1}`;
  if(!term.trim())return {list,index,message:`${at} is empty. Enter text or remove the term.`};
  if(bytes(term)>2048)return {list,index,message:`${at} is longer than 2048 UTF-8 bytes.`};
 }
 return null;
}
const SHOWN_TERMS=3,SHOWN_LENGTH=60;
/** The profile's name or, without one, its terms. Profiles that would read the same also show their ID. */
export function profileLabel(p:ReleaseProfile,all:readonly ReleaseProfile[]):string {
 const text=(q:ReleaseProfile)=>{
  if(q.name?.trim())return q.name;
  const terms=[...q.required,...q.ignored.map(t=>`not ${t}`)];
  if(!terms.length)return 'Unnamed date rule';
  const shown=terms.slice(0,SHOWN_TERMS).map(t=>t.replace(/\s+/g,' ').trim()).join(', ');
  return (shown.length>SHOWN_LENGTH?`${shown.slice(0,SHOWN_LENGTH)}…`:shown)+(terms.length>SHOWN_TERMS?` and ${terms.length-SHOWN_TERMS} more`:'');
 };
 const own=text(p);
 return all.some(q=>q.id!==p.id&&text(q)===own)?`${own} (#${p.id})`:own;
}
export function validate(d:Draft,tags:Tag[]):string {
 const v=d.value;
 if(bytes(d.name)>256)return 'Name exceeds 256 UTF-8 bytes.';
 if(v.required.length>200||v.ignored.length>200)return 'Use at most 200 terms per list.';
 const problem=termProblem(d);if(problem)return problem.message;
 if(!v.required.length&&!v.ignored.length&& !('air_date_restriction' in v&&(v.air_date_restriction||v.allow_season_pack_without_all_episodes_aired)))return 'Add a required or ignored term, or a TV air-date/pack rule.';
 const excluded='excluded_tag_ids' in v?v.excluded_tag_ids:[];
 if(v.tag_ids.length+excluded.length>200||[...v.tag_ids,...excluded].some(id=>!tags.some(t=>t.id===id))||new Set([...v.tag_ids,...excluded]).size!==v.tag_ids.length+excluded.length)return 'Choose up to 200 existing, disjoint include/exclude tags.';
 if('air_date_restriction' in v&&(!/^-?\d+$/.test(d.grace)||!Number.isSafeInteger(Number(d.grace))||Number(d.grace)<-2147483648||Number(d.grace)>2147483647))return 'Grace must be a whole number of days in the signed 32-bit range.';
 if(v.indexers.length>(d.domain==='tv'?200:1)||new Set(v.indexers.map(referenceKey)).size!==v.indexers.length)return 'Choose distinct indexers (up to 200 for TV, one for movies).';
 if(v.enabled&&v.indexers.some(r=>r.kind==='unresolved_source'))return 'Resolve or explicitly remove unavailable source indexers before enabling.';
 return '';
}
export function moveTerm(values:string[],index:number,delta:number):string[]{const out=[...values],next=index+delta;if(next>=0&&next<out.length)[out[index],out[next]]=[out[next],out[index]];return out;}
