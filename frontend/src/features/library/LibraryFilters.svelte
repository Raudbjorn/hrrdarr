<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import type {LibrarySavedFilter, MediaDomain} from '../../lib/api.generated';
  import LibraryFilterEditor from '../../lib/LibraryFilterEditor.svelte';
  import {listSavedFilters} from '../../lib/api';

  const tr = useTranslation();

  let {domain,active,disabled,onapply,statistics=false}: {
    statistics?:boolean;
    domain:MediaDomain;
    active:LibrarySavedFilter|null;
    disabled:boolean;
    onapply:(next:LibrarySavedFilter|null)=>void;
  }=$props();

  let editing=$state<LibrarySavedFilter|null|undefined>(undefined);
  let notice=$state('');
  function ordered(items:LibrarySavedFilter[]){
    return items.sort((a,b)=>a.label.localeCompare(b.label) || a.id-b.id);
  }
  function finish(saved:LibrarySavedFilter|null) {
    const original=editing;
    editing=undefined;
    choices=(choices??[]).filter(item=>item.id!==original?.id);
    if(saved)choices=ordered([...choices,saved]);
    selected=saved?String(saved.id):'';
    notice=saved?'List filter saved.':'List filter deleted.';
    if(original && original.id===active?.id)onapply(saved);
  }
  let choices=$state<LibrarySavedFilter[]|null>(null);
  let busy=$state(false), error=$state('');
  let selected=$state('');
  const chosen=$derived(choices?.find(item=>String(item.id)===selected));
  const changed=$derived(active && choices && !choices.some(item=>item.id===active?.id && item.revision===active?.revision));

  async function reload() {
    if (busy) return;
    notice='';
    busy=true;
    choices=null;
    selected='';
    error='';
    const result=await listSavedFilters(domain);
    busy=false;
    if (!result.ok) { error=result.error; return; }
    const views=domain==='tv'?['series','seriesIndex']:['movie','movies','movieIndex'];
    choices=ordered(result.data.filter(item=>views.includes(item.view) || (statistics && item.view==='statistics')));
    if(active && choices.some(item=>item.id===active?.id && !item.unsupported)) selected=String(active.id);
  }
</script>

{#if active}
  <p role="status">{tr("Saved filter")} <strong>{active.label}</strong> · {active.criteria.join(' and ')}</p>
  <button disabled={disabled} onclick={()=>onapply(null)}>{tr("Clear saved filter")}</button>
{/if}
<details ontoggle={event=>{if(event.currentTarget.open && !choices)void reload();}}>
  <summary>{tr("Saved list filters")}</summary>
  <p>{tr("All conditions must match. Title search also applies.")}</p>
  {#if statistics}<p>{tr("New filters here apply only to Statistics. Editing a library filter also changes it in the library.")}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if editing!==undefined}
    <LibraryFilterEditor {domain} {statistics} original={editing} {disabled} onfinish={finish} oncancel={()=>editing=undefined}/>
  {:else if busy}
    <p role="status">{tr("Loading saved filters…")}</p>
  {:else if error}
    <p role="alert">{tr(error)}</p>
  {:else if choices}
    {#if changed}<p role="alert">{tr("The selected filter changed or was removed. Apply a current filter or clear the selection.")}</p>{/if}
    {#if choices.length}
      <label>{tr("List filter")}
        <select bind:value={selected} disabled={disabled}>
          <option value="">{tr("Choose a filter")}</option>
          {#each choices as choice (choice.id)}
            <option value={String(choice.id)} disabled={!!choice.unsupported}>{choice.label} ({choice.view})</option>
          {/each}
        </select>
      </label>
      {#if chosen && !chosen.unsupported}<p>{chosen.criteria.join(' and ')}</p>{/if}
      <button disabled={disabled||!chosen||!!chosen.unsupported} onclick={()=>chosen && !chosen.unsupported && onapply(chosen)}>{tr("Apply list filter")}</button>
      <button disabled={disabled||!chosen||!!chosen.unsupported} onclick={()=>{notice='';editing=chosen;}}>{tr("Edit list filter")}</button>
      {#each choices as choice (choice.id)}
        {#if choice.unsupported}<p>{choice.label} ({choice.view}) — {choice.unsupported}</p>{/if}
      {/each}
    {:else}
      <p>{tr("No saved list filters for")} {domain==='tv'?tr('TV'):'movies'}.</p>
    {/if}
  {/if}
  {#if editing===undefined}
    {#if choices}<button disabled={disabled} onclick={()=>{notice='';editing=null;}}>{tr("New list filter")}</button>{/if}
    <button disabled={busy} onclick={reload}>{tr("Reload filters")}</button>
  {/if}
</details>

<style>
  details { margin-block: .8rem; }
  summary { cursor: pointer; font-weight: 600; }
  p { overflow-wrap: anywhere; margin-block: .5rem; }
  button { margin-block: .35rem; }
  select { max-width: 100%; }
</style>
