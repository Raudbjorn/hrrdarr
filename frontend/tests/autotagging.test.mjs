import test from 'node:test';
import assert from 'node:assert/strict';
import {parseTextList,parseIntList,newSpec,initFields,emptyRule,toInput,draftFromRule,summarizeCondition,summarizeSpecification,valueLabel} from '../src/lib/autotag-draft.ts';
import {choiceLabel,loadChoices,offeredChoices,pickerFor} from '../src/lib/autotag-choices.ts';
const f=(name,kind,required=true,options=[])=>({name,label:name,kind,required,options});
const schema=[
 {implementation:'genre',label:'Genre',fields:[f('values','text_list')]},
 {implementation:'year',label:'Year',fields:[f('min','integer',false),f('max','integer',false)]},
 {implementation:'root_folder',label:'Root folder',fields:[f('path','text')]},
 {implementation:'collection',label:'Collection',fields:[f('values','integer_list')]},
 {implementation:'series_type',label:'Series type',fields:[f('values','enum_list',true,['standard','anime'])]},
 {implementation:'monitored',label:'Monitored',fields:[f('value','boolean')]},
];
const catalog=[{id:1,media_type:'tv',label:'a'},{id:2,media_type:'tv',label:'b'}];
const entry=name=>schema.find(e=>e.implementation===name);
const draft=(...specs)=>({...emptyRule(),name:' Rule ',tagIds:[1,1,2],specs});
test('list parsers split commas and newlines',()=>{
 assert.deepEqual(parseTextList(' a, b\n\nc ,, '),['a','b','c']);
 assert.deepEqual(parseIntList('1, 2\n3'),[1,2,3]);
 for(const bad of ['1.5','-1','x','9007199254740993'])assert.equal(parseIntList(bad),null);
});
test('valid drafts convert to the documented condition shapes',()=>{
 const g=newSpec(entry('genre'));g.text.values='Drama, Anime';
 const y=newSpec(entry('year'));y.text.min='2000';y.required=true;
 const r=newSpec(entry('root_folder'));r.text.path=' /x ';r.negate=true;
 const c=newSpec(entry('collection'));c.text.values='5,6';
 const s=newSpec(entry('series_type'));s.pick.values=['anime'];
 const m=newSpec(entry('monitored'));m.flag.value=false;
 const res=toInput(draft(g,y,r,c,s,m),schema,catalog);
 assert.ok(res.ok,res.error);
 assert.equal(res.input.name,'Rule');assert.deepEqual(res.input.tag_ids,[1,2]);
 assert.deepEqual(res.input.specifications.map(x=>x.condition),[
  {implementation:'genre',values:['Drama','Anime']},{implementation:'year',min:2000,max:null},{implementation:'root_folder',path:'/x'},
  {implementation:'collection',values:[5,6]},{implementation:'series_type',values:['anime']},{implementation:'monitored',value:false}]);
 assert.equal(res.input.specifications[1].required,true);assert.equal(res.input.specifications[2].negate,true);
});
test('validation mirrors backend bounds',()=>{
 const ok=()=>{const g=newSpec(entry('genre'));g.text.values='Drama';return g;};
 const bad=(d)=>assert.equal(toInput(d,schema,catalog).ok,false);
 bad({...draft(ok()),name:''});bad({...draft(ok()),name:'x'.repeat(257)});bad({...draft(ok()),name:'é'.repeat(129)});
 bad({...draft(ok()),tagIds:[]});bad({...draft(ok()),tagIds:[9]});
 bad({...draft(ok()),tagIds:Array.from({length:65},(_, i)=>i+1)});
 bad(draft());
 bad(draft(...Array.from({length:65},ok)));
 const empty=newSpec(entry('genre'));bad(draft(empty));
 const many=newSpec(entry('genre'));many.text.values=Array.from({length:65},(_, i)=>`v${i}`).join(',');bad(draft(many));
 const noRange=newSpec(entry('year'));bad(draft(noRange));
 const inverted=newSpec(entry('year'));inverted.text.min='2010';inverted.text.max='2000';bad(draft(inverted));
 const huge=newSpec(entry('year'));huge.text.min='10000';bad(draft(huge));
 const rel=newSpec(entry('root_folder'));rel.text.path='x';bad(draft(rel));
 const noPick=newSpec(entry('series_type'));bad(draft(noPick));
 const nameless=ok();nameless.name='';bad(draft(nameless));
 const unknown=ok();unknown.implementation='nope';bad(draft(unknown));
 const eq=newSpec(entry('year'));eq.text.min='2000';eq.text.max='2000';assert.ok(toInput(draft(eq),schema,catalog).ok);
});
test('rules round-trip through drafts and summaries',()=>{
 const rule={id:3,media_type:'tv',name:'R',remove_tags_automatically:true,tag_ids:[2],specifications:[
  {id:1,name:'G',negate:false,required:true,condition:{implementation:'genre',values:['Drama']}},
  {id:2,name:'Y',negate:true,required:false,condition:{implementation:'year',min:2000,max:2010}}]};
 const d=draftFromRule(rule,schema);assert.equal(d.remove,true);
 const res=toInput(d,schema,catalog);assert.ok(res.ok);
 assert.deepEqual(res.input.specifications.map(s=>s.condition),rule.specifications.map(s=>s.condition));
 assert.equal(summarizeCondition(rule.specifications[0].condition),'genre is Drama');
 assert.equal(summarizeCondition(rule.specifications[1].condition),'year 2000–2010');
 assert.equal(summarizeCondition({implementation:'year',min:null,max:5}),'year at most 5');
 // Was 'monitored is yes': issue #298 reports that wording as a raw value leaking into the rule list.
 assert.equal(summarizeCondition({implementation:'monitored',value:true}),'monitored');
 assert.equal(summarizeCondition({implementation:'monitored',value:false}),'unmonitored');
 assert.equal(summarizeSpecification(rule.specifications[1]),'Y: not year 2000–2010');
 initFields(d.specs[0],entry('monitored'));assert.deepEqual(d.specs[0].flag,{value:true});
});
test('enum codes read as words in labels and summaries but are saved as codes',()=>{
 assert.deepEqual(['tba','announced','in_cinemas','released','deleted','continuing','ended','upcoming','standard','daily','anime'].map(valueLabel),
  ['To be announced','Announced','In cinemas','Released','Deleted','Continuing','Ended','Upcoming','Standard','Daily','Anime']);
 assert.equal(valueLabel('new_code'),'new_code');
 assert.equal(summarizeCondition({implementation:'status',values:['in_cinemas','deleted']}),'status is In cinemas, Deleted');
 assert.equal(summarizeCondition({implementation:'minimum_availability',values:['tba']}),'minimum availability is To be announced');
 // Free text that happens to equal a code is the user's own word.
 assert.equal(summarizeCondition({implementation:'genre',values:['anime']}),'genre is anime');
 const s=newSpec(entry('series_type'));s.pick.values=['anime'];
 assert.deepEqual(toInput(draft(s),schema,catalog).input.specifications[0].condition.values,['anime']);
});
test('country codes are checked before saving and the message names the specification',()=>{
 const withCountry=[...schema,{implementation:'original_country',label:'Original country',fields:[f('values','text_list')]}];
 const country=text=>{const s=newSpec(withCountry.at(-1));s.text.values=text;return s;};
 const g=newSpec(entry('genre'));g.text.values='Drama';
 for(const bad of ['us','ISLA','ISL, u1a','Í12'])assert.match(toInput(draft(g,country(bad)),withCountry,catalog).error,/^Specification 2: original countries must be three-letter/,bad);
 assert.deepEqual(toInput(draft(country('isl, USA')),withCountry,catalog).input.specifications[0].condition.values,['isl','USA']);
});
test('pickers name what is missing and keep saved values that no longer exist',()=>{
 assert.match(toInput(draft(newSpec(entry('collection'))),schema,catalog).error,/^Specification 1: choose 1 to 64 collections\.$/);
 assert.match(toInput(draft(newSpec(entry('root_folder'))),schema,catalog).error,/^Specification 1: choose a root folder\.$/);
 assert.equal(pickerFor('genre'),undefined);
 const known=[{value:'5',label:'Saga'}];
 assert.deepEqual(offeredChoices('collection',known,['9','5'],['9']),[...known,{value:'9',label:'Unavailable: ID 9'}]);
 assert.deepEqual(offeredChoices('collection',undefined,['9'],[]),[{value:'9',label:'ID 9'}],'an unread list does not call a value unavailable');
 assert.deepEqual(offeredChoices('root_folder',[],['/gone',''],['']),[{value:'/gone',label:'Unavailable: /gone'}]);
 assert.equal(choiceLabel('root_folder','/tv',undefined),'/tv');
 const rule={id:3,media_type:'movies',name:'R',remove_tags_automatically:false,tag_ids:[1],specifications:[{id:1,name:'C',negate:false,required:false,condition:{implementation:'collection',values:[5,9]}}]};
 const d=draftFromRule(rule,schema);
 d.specs[0].text.values='5';
 assert.equal(d.specs[0].saved.values,'5, 9','unticking a value does not forget that the rule had it');
 assert.equal(summarizeSpecification(rule.specifications[0],known),'C: collection is Saga, Unavailable: ID 9');
});
test('picker lists are read completely from the existing endpoints',async()=>{
 const original=globalThis.fetch,paths=[];
 const answer=body=>new Response(JSON.stringify(body),{status:200});
 const run=async(reply,...args)=>{globalThis.fetch=async url=>{paths.push(String(url));return reply(new URL(String(url),'http://x'));};try{return await loadChoices(...args);}finally{globalThis.fetch=original;}};
 const profiles=[{id:1,name:'HD'},{id:2,name:'UHD'}];
 const paged=url=>{const offset=Number(url.searchParams.get('offset'));return answer({items:profiles.slice(offset,offset+1),total:2,offset,limit:1});};
 assert.deepEqual(await run(paged,'tv','quality_profile'),{ok:true,data:[{value:'1',label:'HD'},{value:'2',label:'UHD'}]});
 assert.equal(paths.length,2);assert.ok(paths.every(p=>p.includes('/api/v1/tv/quality-profiles?')),paths.join());
 assert.deepEqual((await run(()=>answer([{value:-2,label:'Original'},{value:0,label:'Unknown'},{value:1,label:'English'}]),'tv','original_language')).data.map(c=>c.value),['0','1']);
 assert.deepEqual((await run(()=>answer({items:[{id:1,tmdb_id:7000,title:'Saga'},{id:2,tmdb_id:null,title:'Local'}],total:2}),'movies','collection')).data,[{value:'7000',label:'Saga'}]);
 assert.deepEqual((await run(()=>answer({items:[{id:4,path:'/tv'}],total:1}),'tv','root_folder')).data,[{value:'/tv',label:'/tv'}]);
 assert.deepEqual((await run(()=>answer([{id:3,label:'hd',media_type:'tv'}]),'tv','tag')).data,[{value:'3',label:'hd'}]);
 for(const body of [{items:[],total:3},{items:null,total:0},{items:[{id:1,name:'a'},{id:1,name:'b'}],total:2}])assert.equal((await run(()=>answer(body),'tv','quality_profile')).ok,false,JSON.stringify(body));
 assert.equal((await run(()=>new Response('{}',{status:500}),'tv','quality_profile')).ok,false);
});
