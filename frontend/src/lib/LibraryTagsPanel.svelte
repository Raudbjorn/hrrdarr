<script lang="ts">
  import { useTranslation } from './i18n';
  import { onDestroy, untrack } from 'svelte';
  import type { MediaDomain, LibraryItem, Tag, TagAssignmentMode } from './api.generated';
  import type { SettingsWriteState } from './api';
  import { listTags, assignLibraryTags, getLibrary } from './api';
  import { assignmentError, unknownTagWrite } from './tag-draft';

  const tr = useTranslation();
  let { domain, items, selected, catalogVersion, relatedWrite, onwrite, onsaved }: {domain:MediaDomain;items:LibraryItem[];selected:LibraryItem|null;catalogVersion:number;relatedWrite:SettingsWriteState;onwrite:(scope:MediaDomain,state:SettingsWriteState)=>void;onsaved:(items:LibraryItem[])=>void}=$props();
  let catalog=$state<Tag[]>([]), targets=$state<number[]>([]), ids=$state<number[]>([]), mode=$state<TagAssignmentMode>('add'), loading=$state(false), busy=$state(false), uncertain=$state(false), loaded=$state(false), error=$state(''), notice=$state(''), readback=$state<LibraryItem[]>([]);
  let scope=$state<MediaDomain>('tv'), version=$state(-1), epoch=0;
  const stale=$derived(loaded&&version!==catalogVersion);
  const blocked=$derived(busy||loading||uncertain||stale||relatedWrite!=='idle');
  $effect(()=>{if(domain!==scope){scope=domain;++epoch;loading=false;loaded=false;catalog=[];targets=[];ids=[];mode='add';readback=[];error='';notice='';}});
  $effect(()=>{
    if(!loaded && !loading && !error && relatedWrite==='idle')untrack(()=>void reload());
  });
  onDestroy(()=>{++epoch;});
  function matchingOwners(rows:LibraryItem[], owners:number[], media:MediaDomain) {
    return Array.isArray(rows) && rows.length===owners.length &&
      owners.every(id=>rows.some(item=>item?.id===id && item.media_type===media && Array.isArray(item.tag_ids)));
  }
  // Keep checked titles from other pages visible and editable after their scoped readback.
  const choices=$derived([...items, ...readback.filter(row=>targets.includes(row.id) &&
    row.media_type===domain && !items.some(item=>item.id===row.id))]);
  let panel: HTMLElement;
  export async function useSelection(owners: number[], source: LibraryItem[]) {
    panel.focus();
    // A bulk selection can supersede the initial catalogue request before it resolves.
    if (busy || (loading && targets.length) || uncertain || relatedWrite!=='idle') return;
    if (!owners.length || owners.length>25 || new Set(owners).size!==owners.length || owners.some(id=>!source.some(item=>item.id===id && item.media_type===domain))) {
      error='The library selection changed. Select titles again.';
      return;
    }
    if ((targets.length || ids.length) && !window.confirm('Replace the current tag draft with the selected titles?')) return;
    targets=[...owners]; ids=[]; mode='add'; readback=[]; loaded=false; notice='';
    await reload();
  }
  async function reload(){
    if(busy||relatedWrite!=='idle')return;const token=++epoch, media=domain, revision=catalogVersion, ownerIds=[...targets];loading=true;error='';
    const result=await listTags(media);
    // At most 25 selected targets are read, preserving drafts until all reads succeed.
    if(token!==epoch||media!==domain)return;
    const owners=result.ok?await Promise.all(ownerIds.map(id=>getLibrary(media,id))):[];
    if(token!==epoch||media!==domain)return;loading=false;
    if(!result.ok){error=result.error;return;}const failure=owners.find(result=>!result.ok);if(failure&&!failure.ok){error=failure.error;return;}
    const current=owners.flatMap(result=>result.ok?[result.data]:[]);
    if (!Array.isArray(result.data) || result.data.some(tag=>tag?.media_type!==media) ||
        !matchingOwners(current,ownerIds,media)) {
      loaded=false;
      error='Tag assignments did not match the selected titles. Reload and review the selection.';
      return;
    }
    const changed=loaded&&version!==revision;
    if(changed)ids=[];
    catalog=result.data;readback=current;loaded=true;version=revision;uncertain=false;
    onwrite(media,'idle');
    if(current.length)onsaved(current);
    notice=changed?'Catalog changed: tag selection cleared. Choose current labels before applying.':current.length?'Current assignments loaded below. Your selection is retained; review before applying.':'';
  }
  async function save(){
    if(blocked||!loaded||!targets.length||targets.length>25)return;error=assignmentError(ids,catalog,mode);if(error)return;
    busy=true;notice='';onwrite(domain,'busy');const media=domain;
    const result=await assignLibraryTags(media,[...targets],{mode,ids:[...ids]});busy=false;
    if(!result.ok){error=result.error;uncertain=unknownTagWrite(result);onwrite(media,uncertain?'uncertain':'idle');return;}
    if (!matchingOwners(result.data,targets,media)) {
      error='The tag response did not match the selected titles.';
      uncertain=true;
      onwrite(media,'uncertain');
      return;
    }
    readback=result.data;onsaved(result.data);onwrite(media,'idle');notice=`Tags saved for ${result.data.length} library items.`;
  }
  // Library pages already carry assignments. Only selected owners need separate readback.
  const assignments=$derived(choices.filter(item=>item.media_type===domain && Array.isArray(item.tag_ids) && (!targets.length || targets.includes(item.id))));
  const labels=(item:LibraryItem)=>item.tag_ids.map(id=>catalog.find(tag=>tag.id===id)?.label??`Unknown tag ${id}`).join(', ')||'No tags';
</script>
<section bind:this={panel} tabindex="-1" aria-label={tr("Library tags")}>
  <h2>{tr("Library tags")}</h2><p>{tr("Choose up to 25 titles or use a selection from the library, then add, remove or replace their tags. Other library settings are preserved.")}</p>
  {#if error}<p role="alert">{tr(error)}</p>{/if}{#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if uncertain}<p role="alert">Assignment outcome unknown. Reload tags and assignments before another write.</p>{/if}
  {#if stale}<p role="alert">{tr("Tag catalog changed. Reload tags and review your selection before applying.")}</p>{/if}
  {#if relatedWrite!=='idle'}<p role="status">{tr("Finish or reconcile the tag settings write before assigning tags.")}</p>{/if}
  <button disabled={busy||loading||relatedWrite!=='idle'} onclick={reload}>{tr("Reload tags and assignments")}</button>
  {#if loading}<p role="status">{tr("Loading tags and assignments…")}</p>{/if}{#if busy}<p role="status">{tr("Saving tag assignments…")}</p>{/if}
  <fieldset disabled={blocked}><legend>{tr("Library owners")}</legend>
    {#if selected}<button type="button" onclick={()=>{targets=[selected!.id];readback=[selected!];}}>{tr("Use selected library item")}</button>{/if}
    {#each choices as item(item.id)}<label><input type="checkbox" disabled={targets.length>=25&&!targets.includes(item.id)} value={item.id} bind:group={targets} />{item.title} ({item.id})</label>{/each}
    <p>{targets.length} selected</p><button type="button" onclick={()=>{targets=[];readback=[];}}>{tr("Clear owner selection")}</button>
  </fieldset>
  <form onsubmit={event=>{event.preventDefault();void save();}}><fieldset disabled={blocked||!loaded}><legend>{tr("Tag assignment")}</legend><label>{tr("Tag action")}<select bind:value={mode}><option value="add">{tr("Add tags")}</option><option value="remove">{tr("Remove tags")}</option><option value="replace">{tr("Replace all tags")}</option></select></label>
    {#each catalog as tag(tag.id)}<label><input type="checkbox" value={tag.id} bind:group={ids} />{tag.label}</label>{:else}{#if loaded && !loading && !error && !stale}<p>{tr("No tags. Create tags in Tags settings.")}</p>{/if}{/each}
    {#if mode==='replace'&&!ids.length}<p>{tr("Applying this empty selection intentionally removes all tags from the selected owners.")}</p>{/if}
    <button disabled={!targets.length}>{tr("Apply tags")}</button></fieldset></form>
  {#if loaded && assignments.length}<section aria-label={tr("Current tag assignments")}><h3>{tr("Current assignments")}</h3><ul>{#each assignments as item(item.id)}<li>{item.title}: {labels(item)}</li>{/each}</ul></section>{/if}
</section>
