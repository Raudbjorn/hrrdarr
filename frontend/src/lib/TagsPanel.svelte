<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount } from 'svelte';
  import type { MediaDomain, TagDetail, TagOwners } from './api.generated';
  import type { SettingsWriteState } from './api';
  import { listTagDetails, createTag, renameTag, deleteTag, getTagOwners } from './api';
  import {confirmation} from './confirmation';
  import { onReconnect } from './connection';
  import { tagLabelError, unknownTagWrite } from './tag-draft';

  const tr = useTranslation();
  let { relatedWrites, onwrite, onchange, onowner, ondelay, onrelease, onautotag, oncollection, usageVersions }: {relatedWrites:Record<MediaDomain,SettingsWriteState>;onwrite:(domain:MediaDomain,state:SettingsWriteState)=>void;onchange:(domain:MediaDomain)=>void;onowner:(domain:MediaDomain,id:number)=>void;ondelay:(domain:MediaDomain,id:number)=>void;onrelease:(domain:MediaDomain,id:number)=>void;onautotag:(domain:MediaDomain,id:number)=>void;oncollection:(id:number)=>void;usageVersions:Record<MediaDomain,number>} = $props();
  let domain = $state<MediaDomain>('tv'), rows = $state<TagDetail[]>([]), loading = $state(false), busy = $state(false), uncertain = $state(false), loaded = $state(false), shown = $state(false);
  let label = $state(''), editing = $state<number|null>(null), deleting = $state<TagDetail|null>(null), owners = $state<TagOwners|null>(null), ownerTag = $state<TagDetail|null>(null), error = $state(''), notice = $state('');
  let epoch=0, alive=true, usageSeen={tv:0,movies:0};
  let usageStale=$state(false);
  $effect(()=>{const revision=usageVersions[domain];if(revision!==usageSeen[domain]){usageSeen[domain]=revision;usageStale=true;deleting=null;owners=null;ownerTag=null;}});
  const blocked = $derived(busy || loading || uncertain || relatedWrites[domain] !== 'idle');
  // Only a reload the user asked for announces itself.
  async function load(asked=false) {
    if (busy || relatedWrites[domain] !== 'idle') return;
    const version=++epoch, scope=domain, usageVersion=usageVersions[domain]; loading=true; loaded=false; deleting=null; owners=null; ownerTag=null; error=''; notice='';
    const result=await listTagDetails(scope); if(!alive||version!==epoch)return; loading=false;
    if(usageVersion!==usageVersions[scope]||relatedWrites[scope]!=='idle'){usageStale=true;error='Tag usage changed during loading. Reload for current references.';return;}
    if(result.ok){rows=result.data;loaded=shown=true;usageStale=false;uncertain=false;onwrite(scope,'idle');onchange(scope);if(asked)notice=label.trim()||editing!==null?'Tags reloaded. Review the retained label before saving.':'Tags reloaded.';}else error=result.error;
  }
  function switchDomain(next:MediaDomain){if(blocked||next===domain)return;domain=next;rows=[];shown=false;label='';editing=null;notice='';void load();}
  async function save(){
    if(blocked||!loaded)return; error=tagLabelError(label);if(error)return;
    busy=true;deleting=null;onwrite(domain,'busy');const scope=domain;
    const result=editing===null?await createTag(scope,label):await renameTag(scope,editing,label);
    if(!alive)return;busy=false;
    if(!result.ok){error=result.error;uncertain=unknownTagWrite(result);onwrite(scope,uncertain?'uncertain':'idle');if(uncertain)onchange(scope);return;}
    onwrite(scope,'idle');onchange(scope);editing=null;label='';await load();notice='Tag saved.';
  }
  async function remove(){
    if(blocked||!deleting)return;const id=deleting.tag.id,scope=domain;busy=true;onwrite(scope,'busy');error='';
    const result=await deleteTag(scope,id);if(!alive)return;busy=false;deleting=null;
    if(!result.ok){error=result.error;uncertain=unknownTagWrite(result);onwrite(scope,uncertain?'uncertain':'idle');if(uncertain)onchange(scope);return;}
    onwrite(scope,'idle');onchange(scope);await load();notice='Tag deleted.';
  }
  async function showOwners(row:TagDetail,offset=0){
    if(blocked||usageStale)return;const version=++epoch;deleting=null;loading=true;error='';ownerTag=row;owners=null;
    const result=await getTagOwners(domain,row.tag.id,offset);if(!alive||version!==epoch)return;loading=false;if(result.ok)owners=result.data;else error=result.error;
  }
  onMount(()=>{
    void load();
    // An unknown write outcome stays until the user reviews it.
    const forget=onReconnect(()=>{if(!loading&&!uncertain&&!deleting)void load();});
    return()=>{forget();alive=false;++epoch;};
  });
</script>
<section aria-label={tr("Tags settings")}>
  <h1>{tr("Tags")}</h1><nav aria-label="Tags media type"><button disabled={blocked} aria-pressed={domain==='tv'} onclick={()=>switchDomain('tv')}>{tr("TV")}</button><button disabled={blocked} aria-pressed={domain==='movies'} onclick={()=>switchDomain('movies')}>{tr("Movies")}</button></nav>
  <p>{tr("Labels use lowercase letters, digits and hyphens. Creating an existing label returns that tag. TV and movie tags are separate.")}</p>
  {#if error}<p role="alert">{tr(error)}</p>{/if}{#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if uncertain}<p role="alert">{tr("Write outcome unknown. Reload tags and review before any further write.")}</p>{/if}
  {#if relatedWrites[domain]!=='idle'}<p role="status">{tr("Finish or reconcile the library, download-client or delay-profile write before changing tags. Release-profile writes must also finish or reconcile.")}</p>{/if}
  {#if usageStale&&shown}<p role="status">{tr("Provider or profile usage changed. Reload tags for current references.")}</p>{/if}
  <button disabled={busy||loading||relatedWrites[domain]!=='idle'} onclick={()=>load(true)}>{tr("Reload tags")}</button>
  {#if loading}<p role="status">{tr("Loading tags…")}</p>{/if}{#if busy}<p role="status">{tr("Saving tag change…")}</p>{/if}
  <form onsubmit={event=>{event.preventDefault();void save();}}><fieldset disabled={blocked||!loaded}><legend>{editing===null?tr('Create tag'):`Rename tag ${editing}`}</legend><label>{tr("Tag label")}<input bind:value={label} required maxlength="128" /></label><button aria-keyshortcuts="Control+s Meta+s">{editing===null?tr('Create tag'):tr('Save tag')}</button>{#if editing!==null}<button type="button" onclick={()=>{editing=null;label='';}}>{tr("Cancel rename")}</button>{/if}</fieldset></form>
  {#if shown}<ul>{#each rows as row(row.tag.id)}<li><strong>{row.tag.label}</strong> · {row.download_client_ids.length} {tr("download clients ·")} {row.provider_ids.length} {tr("provider scopes ·")} {row.import_list_ids.length} {tr("lists ·")} {row.notification_ids.length} {tr("notifications ·")} {row.owner_count} {tr("library owners ·")} {row.delay_profile_ids.length} {tr("delay profiles ·")} {row.release_profile_ids.length} {tr("included /")} {row.excluded_release_profile_ids.length} {tr("excluded release profiles ·")} {row.auto_tagging_ids.length} {tr("auto tagging rules")}{#if domain==='movies'} · {row.collection_ids.length} {tr("collections")}{/if} <button disabled={blocked||!loaded} onclick={()=>{deleting=null;editing=row.tag.id;label=row.tag.label;}}>{tr("Rename")} {row.tag.label}</button> <button disabled={blocked||!loaded||usageStale} onclick={()=>showOwners(row)}>{tr("Usage of")} {row.tag.label}</button> <button disabled={blocked||!loaded||usageStale} onclick={()=>deleting=row}>{tr("Delete")} {row.tag.label}</button></li>{:else}<li>{tr("No tags in this media type.")}</li>{/each}</ul>{/if}
  {#if deleting}<div role="group" aria-label={tr("Confirm tag deletion")} {@attach confirmation(()=>{if(!busy)deleting=null;})}><p>{tr("Delete tag “")}{deleting.tag.label}{tr("”? Assigned tags cannot be deleted; remove their library, list, notification, provider, profile")}{domain==='movies'?', auto tagging rule and collection':' and auto tagging rule'} {tr("references first.")}</p><button disabled={blocked} onclick={remove}>{tr("Confirm delete tag")}</button><button disabled={busy} onclick={()=>deleting=null}>{tr("Cancel tag deletion")}</button></div>{/if}
  {#if ownerTag&&owners}<section aria-label={tr("Tag usage")}><h2>{ownerTag.tag.label}: {owners.total} {tr("library owners")}</h2><ul>
    {#each ownerTag.provider_ids as id}<li>Provider scope {owners.names[`provider:${id}`] ?? "(unavailable)"}</li>{/each}
    {#each ownerTag.import_list_ids as id}<li>{tr("Import list")} {owners.names[`list:${id}`] ?? "(unavailable)"}</li>{/each}
    {#each ownerTag.notification_ids as id}<li>{tr("Notification")} {owners.names[`notification:${id}`] ?? "(unavailable)"}</li>{/each}
    {#each ownerTag.auto_tagging_ids as id}<li><button disabled={blocked||usageStale} onclick={()=>onautotag(domain,id)}>{tr("Open auto tagging rule")} {owners.names[`rule:${id}`] ?? "(unavailable)"}</button></li>{/each}
    {#each ownerTag.collection_ids as id}<li><button disabled={blocked||usageStale} onclick={()=>oncollection(id)}>{tr("Open collection")} {owners.names[`collection:${id}`] ?? "(unavailable)"}</button></li>{/each}
    {#each ownerTag.download_client_ids as id}<li>{tr("Download client")} {owners.names[`provider:${id}`] ?? "(unavailable)"}</li>{/each}</ul>
    <ul>{#each ownerTag.delay_profile_ids as id}<li><button disabled={blocked||usageStale} onclick={()=>ondelay(domain,id)}>{tr("Open delay profile")} {owners.names[`delay:${id}`] ?? "(unavailable)"}</button></li>{/each}</ul>
    <ul>{#each ownerTag.release_profile_ids as id}<li>{tr("Included:")} <button disabled={blocked||usageStale} onclick={()=>onrelease(domain,id)}>Open release profile {owners.names[`release:${id}`] ?? "(unavailable)"}</button></li>{/each}{#each ownerTag.excluded_release_profile_ids as id}<li>{tr("Excluded:")} <button disabled={blocked||usageStale} onclick={()=>onrelease(domain,id)}>{tr("Open excluded release profile")} {owners.names[`release:${id}`] ?? "(unavailable)"}</button></li>{/each}</ul>
    <ul>{#each owners.ids as id}<li><button disabled={blocked} onclick={()=>onowner(domain,id)}>{tr("Open")} {domain==='tv'?'series':'movie'} {owners.names[`owner:${id}`] ?? "(unavailable)"}</button></li>{:else}<li>{tr("No library assignments.")}</li>{/each}</ul>
    <button disabled={blocked||owners.offset===0} onclick={()=>showOwners(ownerTag!,Math.max(0,owners!.offset-25))}>{tr("Previous owners")}</button><button disabled={blocked||owners.offset+owners.limit>=owners.total} onclick={()=>showOwners(ownerTag!,owners!.offset+owners!.limit)}>{tr("Next owners")}</button></section>{/if}
</section>
