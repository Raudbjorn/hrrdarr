<script lang="ts" generics="T">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import {untrack} from 'svelte';
  import {MAX_VIEW_NAMES, readViews, viewName, type NamedView} from './saved-views';

  const tr = useTranslation();
  let {label, scope, disabled, current, decode, apply, reset, legacyKey}: {
    label:string; scope:string; disabled:boolean;
    current:()=>T; decode:(value:unknown)=>T|null; apply:(options:T)=>void;
    reset:()=>void; legacyKey?:string;
  }=$props();

  let views=$state.raw<NamedView<T>[]>([]), selected=$state(''), name=$state('');
  let error=$state(''), notice=$state(''), damaged=$state(false);
  let original:string|null=null;
  const key=$derived('hrrdarr.named-filters.v1.'+scope);
  const chosen=$derived(views.find(row=>row.name===selected));
  const unavailable='Browser storage unavailable. You can still filter this list.';

  function reload(){
    error=notice=selected='';
    views=[];
    name='Default';
    damaged=false;
    try {
      original=localStorage.getItem(key);
      let saved=readViews(original,scope,decode);
      if(original===null && legacyKey){
        const legacy=localStorage.getItem(legacyKey);
        if(legacy!==null){
          let old:T|null=null;
          try{if(legacy.length<=512)old=decode(JSON.parse(legacy));}catch{old=null;}
          saved=old?[{name:'Default',options:old}]:null;
        }
      }
      if(!saved){
        damaged=true;
        error='The saved filters are invalid for this list. Remove them or reload after correcting browser storage.';
        return;
      }
      views=saved;
      selected=views[0]?.name??'';
      name=selected||'Default';
    } catch {error=unavailable;}
  }
  $effect(()=>{scope;legacyKey;untrack(reload);});

  function fresh():boolean{
    try{
      if(localStorage.getItem(key)===original)return true;
      error='Saved filters changed in another tab. Reload them before continuing.';
    }catch{error=unavailable;}
    return false;
  }
  function store(next:NamedView<T>[], preferred:string, message:string){
    if(!fresh())return;
    const raw=JSON.stringify({scope,views:next});
    const parsed=readViews(raw,scope,decode);
    if(!parsed){error='These filters exceed the storage limit for this list.';return;}
    try{
      // An empty list also records that the old single Wanted preset was removed.
      localStorage.setItem(key,raw);
      original=raw;
      views=parsed;
      selected=preferred||views[0]?.name||'';
      name=selected||'Default';
      damaged=false;
      notice=message;
    }catch{error=unavailable;}
  }
  function save(replace:boolean){
    if(disabled||damaged)return;
    error=notice='';
    const label=viewName(name);
    if(!label){error='Enter a filter name of 1 to 64 characters.';return;}
    const keep=views.filter(row=>!replace||row.name!==selected);
    if(keep.some(row=>row.name.toLowerCase()===label.toLowerCase())){
      error='That name is already in use. Choose a new name or update the saved filter.';return;
    }
    if(keep.length>=MAX_VIEW_NAMES){error='Remove a filter before adding another. Each list holds up to '+MAX_VIEW_NAMES+'.';return;}
    const options=decode(current());
    if(!options){error='Check the filter fields before saving.';return;}
    store([...keep,{name:label,options}],label,'Filters saved in this browser.');
  }
  function restore(){
    error=notice='';
    if(disabled||damaged||!fresh())return;
    if(!chosen){notice='No saved filters for this list.';return;}
    const options=decode(chosen.options);
    if(!options){error='These filters are invalid for this list.';return;}
    apply(options);
    notice='Saved filters applied.';
  }
  async function forget(){
    error=notice='';
    if(disabled||(!chosen&&!damaged)||!fresh())return;
    if(!await confirmAction(damaged?'Remove the invalid filters for this list?':'Remove “'+selected+'” from this browser?'))return;
    store(views.filter(row=>row.name!==selected),'','Saved filters removed.');
  }
</script>

<details>
  <summary>{tr("Saved")} {label} {tr("filters")}</summary>
  <p>{tr("Saved in this browser for this list and media choice. Applying starts on page one.")}</p>
  <fieldset disabled={disabled}>
    <legend class="sr-only">{label} {tr("filters")}</legend>
    {#if !damaged}
      {#if views.length}
        <label>{tr("Saved")} {label} filter
          <select value={selected} onchange={event=>{name=selected=event.currentTarget.value;error=notice='';}}>
            {#each views as view (view.name)}<option value={view.name}>{view.name}</option>{/each}
          </select>
        </label>
      {/if}
      <label>{label} {tr("filter name")}<input maxlength="64" bind:value={name}/></label>
      <button aria-keyshortcuts="Control+s Meta+s" type="button" onclick={()=>save(false)}>{tr("Save filters")}</button>
      {#if chosen}<button type="button" onclick={()=>save(true)}>{tr("Update saved filter")}</button>{/if}
      <button type="button" onclick={restore}>{tr("Apply saved filters")}</button>
    {/if}
    {#if chosen||damaged}<button type="button" onclick={forget}>{tr("Remove saved filters")}</button>{/if}
    <button type="button" onclick={()=>{notice=error='';reset();}}>{tr("Reset filters")}</button>
    <button type="button" onclick={reload}>{tr("Reload saved filters")}</button>
  </fieldset>
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
</details>

<style>
  summary{font-weight:600;cursor:pointer}
  details{margin-block:1rem;overflow-wrap:anywhere}
  fieldset{display:flex;flex-wrap:wrap;align-items:end;gap:.6rem;padding:0;border:0;min-width:0}
  label{display:grid;min-width:0;max-width:100%}
  input,select{width:100%;max-width:100%;min-width:0}
</style>
