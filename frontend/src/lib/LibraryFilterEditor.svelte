<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import {onDestroy,untrack} from 'svelte';
  import type {LibraryFilterCondition,LibrarySavedFilter,MediaDomain} from './api.generated';
  import {booleanField,columns,columnKeys} from './display';
  import type {LibrarySort} from './api.generated';
  import {deleteListFilter,saveListFilter,listTags,listQualityProfiles,listRootFolders,type Result} from './api';

  const tr = useTranslation();

  let {domain,original,disabled,onfinish,oncancel,statistics=false}:{
    statistics?:boolean;
    domain:MediaDomain; original:LibrarySavedFilter|null; disabled:boolean;
    onfinish:(saved:LibrarySavedFilter|null)=>void; oncancel:()=>void;
  }=$props();
  // A save may finish after navigation mounted a different library.
  let alive=true;
  onDestroy(()=>{alive=false;});
  const initial=untrack(()=>original);
  let label=$state(initial?.label??'');
  let conditions=$state<LibraryFilterCondition[]>(initial?.conditions.map(c=>({...c}))??[{operator:'title_contains',value:''}]);
  let busy=$state(false), uncertain=$state(false), message=$state('');
  type Choice={value:number|string,label:string};
  const MAX_OPTIONS=10_000;
  let choices=$state<Record<string,Choice[]>>({type:['standard','anime','daily'].map(value=>({value,label:value}))});
  let failures=$state<Record<string,string>>({});
  const loading=new Set<string>();
  async function load(kind:string) {
    if(loading.has(kind)||choices[kind])return;
    loading.add(kind);
    delete failures[kind];
    const options:Choice[]=[];
    async function pages<T>(fetch:(domain:MediaDomain,offset:number)=>Promise<Result<{items:T[],total:number}>>,map:(item:T)=>Choice){
      for(let offset=0;alive && offset<MAX_OPTIONS;){
        const page=await fetch(domain,offset);
        if(!page.ok)return page.error;
        if(page.data.total>MAX_OPTIONS)break;
        options.push(...page.data.items.map(map));
        offset+=page.data.items.length;
        if(offset>=page.data.total)return '';
        if(!page.data.items.length)break;
      }
      return 'Cannot load the complete selection.';
    }
    let error='';
    if(kind==='tag'){
      const result=await listTags(domain);
      if(result.ok)options.push(...result.data.map(t=>({value:t.id,label:t.label})));
      else error=result.error;
    }else if(kind==='profile')error=await pages(listQualityProfiles,p=>({value:p.id,label:p.name}));
    else if(kind==='root')error=await pages(listRootFolders,r=>({value:r.path,label:r.path}));
    loading.delete(kind);
    if(!alive)return;
    if(error)failures[kind]=error;
    else choices[kind]=options;
  }
  $effect(()=>{
    for(const condition of conditions){
      const kind=condition.operator.split('_')[0];
      if(Array.isArray(condition.value))untrack(()=>void load(kind));
    }
  });
  function options(kind:string,selected:(number|string)[]){
    const available=choices[kind]??[];
    return [...available,...selected.filter(v=>!available.some(o=>o.value===v)).map(value=>({value,label:'Unavailable: '+value}))];
  }
  const invalidSelection=$derived(conditions.some(c=>Array.isArray(c.value) &&
    (!choices[c.operator.split('_')[0]] || !c.value.length || c.value.length>200)));
  const fields=$derived(columnKeys(domain).filter(k=>!['year','profile','tags','monitoring'].includes(k)));
  function kind(key:LibrarySort){
    if(['added','next_airing','previous_airing','in_cinemas','digital_release','physical_release','release_date'].includes(key))return 'date';
    if(booleanField(key,domain))return 'boolean';
    if(key.endsWith('rating')||['progress','files','size','average_size','episodes','seasons','latest_season','missing','original_language'].includes(key))return 'number';
    return 'text';
  }
  const operators={
    field:'Library field',
    tag_includes:'Has any tag',tag_excludes:'Has none of tags',
    profile_includes:'Quality profile in',profile_excludes:'Quality profile outside',
    type_includes:'Series type in',type_excludes:'Series type outside',
    root_includes:'Under root folder',root_excludes:'Outside root folder',
    title_contains:'Title contains', title_equals:'Title equals', title_excludes:'Title excludes',
    monitored:'Monitoring', year:'Year is', year_before:'Year before', year_after:'Year after',
  } satisfies Record<LibraryFilterCondition['operator'],string>;
  function change(index:number,operator:string){
    switch(operator){
      case 'field':conditions[index]={operator,value:{field:'status',comparison:'equal',values:['']}};break;
      case 'tag_includes':case 'tag_excludes':case 'profile_includes':case 'profile_excludes':
      case 'root_includes':case 'root_excludes':case 'type_includes':case 'type_excludes':
        conditions[index]={operator,value:[]};break;
      case 'title_contains':case 'title_equals':case 'title_excludes':
        conditions[index]={operator,value:''};break;
      case 'monitored':conditions[index]={operator,value:true};break;
      case 'year':case 'year_before':case 'year_after':
        conditions[index]={operator,value:new Date().getFullYear()};break;
    }
  }
  async function write(remove=false) {
    if (busy||disabled||uncertain||(!remove && invalidSelection)) return;
    if(remove && (!original||!await confirmAction('Delete the saved filter “'+original.label+'”?')))return;
    busy=true; message='';
    const result=remove && original
      ?await deleteListFilter(domain,original.id,{revision:original.revision})
      :await saveListFilter(domain,original?.id??null,{
        label,revision:original?.revision??null,conditions,view:statistics && !original?'statistics':undefined
      });
    if(!alive)return;
    busy=false;
    if(!result.ok){
      uncertain=result.status===undefined || result.status>=500 || result.status===404 || result.code==='saved_filter_changed';
      message=result.error+(uncertain?' Cancel and reload filters to check the saved version before retrying.':'');
      return;
    }
    onfinish(result.data??null);
  }
</script>

<form onsubmit={event=>{event.preventDefault();void write();}}>
  <fieldset disabled={busy||disabled||uncertain}>
    <legend>{original?tr('Edit'):tr('New')} {tr("list filter")}</legend>
    <label>{tr("Filter name")}<input required maxlength="256" bind:value={label}/></label>
    {#each conditions as condition,i}
      <div>
        <label>{tr("Condition")} {i+1}
          <select value={condition.operator} onchange={e=>change(i,e.currentTarget.value)}>
            {#each Object.entries(operators).filter(([key])=>domain==='tv'||!key.startsWith('type_')) as [key,name]}<option value={key}>{name}</option>{/each}
          </select>
        </label>
        {#if condition.operator==='field'}
          {@const rule=condition.value}
          {@const type=kind(rule.field)}
          <label>Field {i+1}<select bind:value={rule.field} onchange={()=>{rule.comparison='equal';rule.values=[''];}}>
            {#each fields as key}<option value={key}>{key==='size'?'Size (bytes)':columns[key]}</option>{/each}
          </select></label>
          <label>Comparison {i+1}<select bind:value={rule.comparison}>
            <option value="equal">Is</option><option value="notEqual">Is not</option>
            {#if type==='date'||type==='number'}
              <option value="lessThan">{type==='date'?'Before':'Less than'}</option>
              <option value="greaterThan">{type==='date'?'After':'Greater than'}</option>
            {:else if type==='text'}
              <option value="contains">Contains</option><option value="notContains">Does not contain</option>
            {/if}
          </select></label>
          {#each rule.values as value,j}
            {#if type==='boolean'}
              <label>Value {i+1}<select required bind:value={rule.values[j]}><option value="">Choose</option><option value="true">Yes</option><option value="false">No</option></select></label>
            {:else}
              <label>Value {i+1}<input {type} required step="any" maxlength="1024" value={value} oninput={e=>rule.values[j]=e.currentTarget.value}/></label>
            {/if}
            {#if rule.values.length>1}<button type="button" onclick={()=>rule.values.splice(j,1)}>Remove value</button>{/if}
          {/each}
          {#if !['lessThan','greaterThan'].includes(rule.comparison)&&type!=='boolean'}
            <button type="button" disabled={rule.values.length>=200} onclick={()=>rule.values.push('')}>Add alternative</button>
          {/if}
        {:else if Array.isArray(condition.value)}
          {@const kind=condition.operator.split('_')[0]}
          {#if failures[kind]}
            <p role="alert">{failures[kind]}</p><button type="button" onclick={()=>load(kind)}>{tr("Retry options")}</button>
          {:else if !choices[kind]}<p role="status">{tr("Loading options…")}</p>
          {:else}
            <label>{tr("Values")} {i+1} {tr("(choose 1 to 200)")}
              <select multiple required bind:value={condition.value}>
                {#each options(kind,condition.value) as option}
                  <option value={option.value}>{option.label}</option>
                {/each}
              </select>
            </label>
            {#if !choices[kind].length}<p>{tr("No options configured.")}</p>{/if}
          {/if}
        {:else if condition.operator==='monitored'}
          <label>{tr("Monitoring")} {i+1}
            <select bind:value={condition.value}>
              <option value={true}>{tr("Monitored")}</option>
              <option value={false}>{tr("Unmonitored")}</option>
            </select>
          </label>
        {:else if condition.operator==='year'||condition.operator==='year_after'||condition.operator==='year_before'}
          <label>{tr("Year")} {i+1}<input type="number" required min="1" max="9999" bind:value={condition.value}/></label>
        {:else}
          <label>{tr("Title")} {i+1}<input required maxlength="120" bind:value={condition.value}/></label>
        {/if}
        <button type="button" disabled={conditions.length===1} onclick={()=>conditions.splice(i,1)}>{tr("Remove condition")} {i+1}</button>
      </div>
    {/each}
    <button type="button" disabled={conditions.length>=64} onclick={()=>conditions.push({operator:'monitored',value:true})}>{tr("Add condition")}</button>
    <button aria-keyshortcuts="Control+s Meta+s" disabled={!label.trim()||invalidSelection}>{tr("Save list filter")}</button>
    {#if original}<button type="button" onclick={()=>write(true)}>{tr("Delete list filter")}</button>{/if}
  </fieldset>
  {#if busy}<p role="status">{tr("Updating saved filters…")}</p>{/if}
  {#if message}<p role="alert">{message}</p>{/if}
  <button type="button" disabled={busy} onclick={oncancel}>{tr("Cancel filter edit")}</button>
</form>

<style>
  fieldset { min-inline-size: 0; margin-block: .75rem; border: 1px solid #a5b6c8; }
  fieldset div { margin-block: .5rem; border-block-start: 1px solid #d7e0e7; padding-block-start: .5rem; }
  input,select { max-width: 100%; }
  button { margin-block: .35rem; }
</style>
