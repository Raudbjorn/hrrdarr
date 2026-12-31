<script lang="ts">
  import { useTranslation } from './i18n';
  const tr = useTranslation();
  // Bulk edit and delete of the selected import lists (api.014). The server applies the change to every
  // selected list at the revision shown, or to none, so a failure never leaves a partial batch.
  import type {ImportList,ImportListMonitor,ImportListTagMode,MinimumAvailability,SeriesType} from './api.generated';
  import {bulkEditImportLists,bulkDeleteImportLists,IMPORT_LIST_MAX_BULK} from './api';
  import {blankBulkForm,buildBulkEdit,refsOf,selectionDomains,describeBulkDone,describeBulkFailure,bulkUpdatePending,bulkDeletePending,forDomain,type BulkForm,type BulkPending,type Toggle} from './import-list-bulk';
  import {uncertainFailure} from './write-readback';
  import {SERIES_TYPES,AVAILABILITIES,DOMAIN_LABELS} from './import-list-draft';

  interface Props {
    lists: ImportList[];
    /** Already filtered to the selection's media type; empty when the selection mixes types. */
    profiles: {id:number;name:string}[];
    roots: {id:number;path:string}[];
    tags: {id:number;label:string}[];
    minimumFor: (list:ImportList)=>number;
    onapplied: (updated:ImportList[])=>void;
    ondeleted: (ids:string[])=>void;
    oncancel: ()=>void;
    /** The parent locks selection and other writes while a request is pending. */
    onbusy: (busy:boolean)=>void;
    /** A lost response or 5xx: the parent locks writes until a reload reconciles the batch. */
    onuncertain: (pending:BulkPending,error:string)=>void;
  }
  let {lists,profiles,roots,tags,minimumFor,onapplied,ondeleted,oncancel,onbusy,onuncertain}:Props=$props();

  let form:BulkForm=$state(blankBulkForm());
  let busy=$state(false);
  function setBusy(value:boolean){busy=value;onbusy(value);}
  let error=$state('');
  let status=$state('');
  const domains=$derived(selectionDomains(lists));
  const single=$derived(domains.length===1?domains[0]:null);
  // Values for the other media type would be hidden yet still refuse every Apply.
  let shownFor:typeof single|undefined;
  $effect(()=>{const now=single;if(shownFor!==undefined&&shownFor!==now)form=forDomain(form,now);shownFor=now;});
  const toggles:{key:'enabled'|'automaticAdd'|'searchOnAdd';label:string}[]=[
    {key:'enabled',label:'Enabled'},{key:'automaticAdd',label:'Add items automatically'},{key:'searchOnAdd',label:'Search on add'},
  ];
  const monitors=$derived<{value:ImportListMonitor;label:string}[]>(single==='tv'
    ?[{value:'all',label:'All seasons'},{value:'first_season',label:'First season'},{value:'last_season',label:'Last season'},{value:'none',label:'None'}]
    :[{value:'all',label:'Monitored'},{value:'none',label:'Not monitored'}]);

  function setToggle(key:'enabled'|'automaticAdd'|'searchOnAdd'|'seasonFolder',value:string){form[key]=(value==='on'||value==='off'?value:'') as Toggle;}
  function toggleTag(id:number,checked:boolean){form.tagIds=checked?[...form.tagIds,id]:form.tagIds.filter(t=>t!==id);}

  // Each request works on a snapshot of the selection taken before it is sent, so the outcome
  // reported (or reconciled) is about exactly the lists the server was asked to change.
  async function apply(){
    if(busy)return;
    error='';status='';
    const targets=[...lists];
    const built=buildBulkEdit(targets,form,minimumFor);
    if(!built.ok){error=built.error;return;}
    setBusy(true);
    try{
      const r=await bulkEditImportLists(built.edit);
      if(!r.ok){
        if(uncertainFailure(r)){onuncertain(bulkUpdatePending(targets),r.error);return;}
        error=describeBulkFailure(r.error);return;
      }
      status=describeBulkDone(r.data.items.length);
      form=blankBulkForm();
      onapplied(r.data.items);
    }finally{setBusy(false);}
  }
  async function remove(){
    if(busy)return;
    const targets=[...lists];
    if(targets.length<1||targets.length>IMPORT_LIST_MAX_BULK){error=`Select 1 to ${IMPORT_LIST_MAX_BULK} import lists.`;return;}
    const names=targets.map(l=>`"${l.name}"`).join(', ');
    if(!window.confirm(`Delete ${targets.length} import ${targets.length===1?'list':'lists'} (${names})? Their sync history is discarded; series and movies they added stay in the library.`))return;
    error='';status='';setBusy(true);
    try{
      const r=await bulkDeleteImportLists(refsOf(targets));
      if(!r.ok){
        if(uncertainFailure(r)){onuncertain(bulkDeletePending(targets),r.error);return;}
        error=describeBulkFailure(r.error);return;
      }
      ondeleted(targets.map(l=>l.id));
    }finally{setBusy(false);}
  }
  function onkeydown(e:KeyboardEvent){if(e.key==='Escape'&&!busy){e.preventDefault();oncancel();}}
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<section aria-label={tr("Bulk edit import lists")} {onkeydown}>
  <fieldset disabled={busy}>
    <legend>{tr("Edit")} {lists.length} {tr("selected import")} {lists.length===1?'list':'lists'} ({domains.map(d=>DOMAIN_LABELS[d]).join(' and ')})</legend>
    <p class="meta">{tr("Leave a setting on “Keep” to leave each list's own value. Names, sources and credentials stay per list.")}</p>
    {#each toggles as t (t.key)}
      <label>{t.label}
        <select aria-label={t.label} value={form[t.key]} onchange={e=>setToggle(t.key,e.currentTarget.value)}>
          <option value="">{tr("Keep")}</option><option value="on">On</option><option value="off">{tr("Off")}</option>
        </select>
      </label>
    {/each}
    <label>{tr("Monitor")}
      <select aria-label={tr("Monitor")} bind:value={form.monitor}>
        <option value="">{tr("Keep")}</option>
        {#each monitors as m (m.value)}<option value={m.value}>{m.label}</option>{/each}
      </select>
    </label>
    {#if single==='tv'}
      <label>{tr("Series type")}
        <select aria-label={tr("Series type")} value={form.seriesType} onchange={e=>{form.seriesType=e.currentTarget.value as ''|SeriesType;}}>
          <option value="">{tr("Keep")}</option>{#each SERIES_TYPES as s (s.value)}<option value={s.value}>{s.label}</option>{/each}
        </select>
      </label>
      <label>{tr("Season folders")}
        <select aria-label={tr("Season folders")} value={form.seasonFolder} onchange={e=>setToggle('seasonFolder',e.currentTarget.value)}>
          <option value="">{tr("Keep")}</option><option value="on">On</option><option value="off">{tr("Off")}</option>
        </select>
      </label>
    {:else if single==='movies'}
      <label>{tr("Minimum availability")}
        <select aria-label={tr("Minimum availability")} value={form.minimumAvailability} onchange={e=>{form.minimumAvailability=e.currentTarget.value as ''|MinimumAvailability;}}>
          <option value="">{tr("Keep")}</option>{#each AVAILABILITIES as a (a.value)}<option value={a.value}>{a.label}</option>{/each}
        </select>
      </label>
    {/if}
    {#if single}
      <label>{tr("Quality profile")}
        <select aria-label={tr("Quality profile")} bind:value={form.qualityProfileId}>
          <option value="">{tr("Keep")}</option>{#each profiles as p (p.id)}<option value={String(p.id)}>{p.name}</option>{/each}
        </select>
      </label>
      <label>{tr("Root folder")}
        <select aria-label={tr("Root folder")} bind:value={form.rootFolderId}>
          <option value="">{tr("Keep")}</option>{#each roots as r (r.id)}<option value={String(r.id)}>{r.path}</option>{/each}
        </select>
      </label>
      <label>{tr("Tags")}
        <select aria-label={tr("Tag change")} value={form.tagMode} onchange={e=>{form.tagMode=e.currentTarget.value as ''|ImportListTagMode;}}>
          <option value="">{tr("Keep")}</option><option value="add">{tr("Add these tags")}</option><option value="remove">{tr("Remove these tags")}</option><option value="replace">{tr("Replace with these tags")}</option>
        </select>
      </label>
      {#if form.tagMode}
        {#if tags.length===0}<p class="meta">No {single==='tv'?tr('TV'):'movie'} {tr("tags exist yet.")}</p>{/if}
        {#each tags as t (t.id)}
          <label class="inline"><input type="checkbox" checked={form.tagIds.includes(t.id)} onchange={e=>toggleTag(t.id,e.currentTarget.checked)}/>{t.label}</label>
        {/each}
      {/if}
    {:else}
      <p class="meta">{tr("Quality profile, root folder and tags belong to one media type. Select only TV or only movie lists to change them.")}</p>
    {/if}
    <label>{tr("Interval (minutes)")}
      <input type="number" inputmode="numeric" aria-label={tr("Interval minutes")} placeholder={tr("Keep")} min={Math.max(...lists.map(minimumFor))} max="43200" value={form.intervalMinutes} oninput={e=>{form.intervalMinutes=e.currentTarget.value;}}/>
    </label>
    <div class="actions">
      <button type="button" onclick={apply}>{busy?tr('Applying…'):tr('Apply to selected')}</button>
      <button type="button" onclick={remove}>{tr("Delete selected")}</button>
      <button type="button" onclick={oncancel}>{tr("Cancel")}</button>
    </div>
  </fieldset>
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  <p aria-live="polite" class="meta">{status}</p>
</section>

<style>
  section{margin-top:1rem;min-width:0}fieldset{display:grid;gap:.6rem;border:1px solid #cbd5de;padding:1rem;min-width:0}label{display:grid;gap:.2rem;min-width:0}label.inline{display:flex;gap:.4rem;align-items:center;flex-wrap:wrap}input[type=number],select{max-width:40rem;width:100%;box-sizing:border-box}[role=alert]{border-left:3px solid #a12637;padding-left:.75rem;color:var(--danger, #a12637);overflow-wrap:anywhere}button{min-height:2.5rem}.meta{color:var(--muted, #5b6e7c);margin:.3rem 0}.actions{display:flex;gap:.6rem;flex-wrap:wrap;align-items:center}
</style>
