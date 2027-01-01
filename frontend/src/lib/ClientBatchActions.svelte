<script lang="ts">
  import { useTranslation } from './i18n';
  import type {MediaDomain,Provider,ProviderBatchItem,ProviderChanges,ProviderSelectionItem,Tag,TagAssignmentMode} from './api.generated';
  import {deleteProviders,getProvider,listTags,testAllProviders,updateProviders,type SettingsWriteState} from './api';
  import {isDownloadClient} from './provider-draft';

  const tr = useTranslation();

  let {items,locked,tagVersions,onwrite,onrefresh}:{
    items:Provider[];locked:boolean;tagVersions:Record<MediaDomain,number>;
    onwrite:(state:SettingsWriteState)=>void;onrefresh:()=>Promise<void>;
  }=$props();
  type Action='enable'|'disable'|'priority'|'delete'|TagAssignmentMode;
  let domain=$state<MediaDomain>('tv'),action=$state<Action>('priority');
  let priority=$state(1),selected=$state<string[]>([]),tagIds=$state<number[]>([]);
  let tags=$state<Tag[]>([]),tagVersion=$state(-1),loadingTags=$state(false),tagError=$state('');
  let write=$state<SettingsWriteState>('idle'),pending=$state<ProviderSelectionItem[]>([]);
  let notice=$state(''),error=$state(''),confirming=$state(false),report=$state<string[]>([]);
  let tests=$state<ProviderBatchItem[]>([]);
  $effect(()=>onwrite(write));
  const busy=$derived(locked||loadingTags||write!=='idle');
  const tagging=$derived(action==='add'||action==='remove'||action==='replace');
  const clients=$derived(items.filter(p=>isDownloadClient(p)&&p.settings[domain]));
  const key=(p:Provider)=>`${p.id}:${p.revision}`;
  const shared=(p:Provider)=>!!(p.settings.tv&&p.settings.movies);
  const chosen=$derived(clients.filter(p=>selected.includes(key(p))&&(tagging||!shared(p))));
  const stale=$derived(selected.length!==chosen.length);
  const staleTags=$derived(tagging&&tagVersion!==tagVersions[domain]);
  const cannotApply=$derived(busy||stale||!chosen.length||staleTags||
    (tagging&&(!!tagError||(action!=='replace'&&!tagIds.length))));

  function clear(){
    selected=[];tagIds=[];tests=[];report=[];confirming=false;error=notice=tagError='';
  }
  async function loadTags(){
    if(busy)return;
    tagIds=[];tagError='';loadingTags=true;
    const version=tagVersions[domain];
    const result=await listTags(domain);loadingTags=false;
    if(!result.ok){tagError=result.error;return;}
    tags=result.data;tagVersion=version;
  }
  let testIndexers=$state(false);
  async function testAll(indexers:boolean){
    if(busy)return;
    testIndexers=indexers;
    tests=[];report=[];confirming=false;error='';notice=indexers?'Testing saved indexers…':'Testing saved clients…';write='busy';
    const result=await testAllProviders({kind:indexers?'indexer':'download_client',media_type:domain});
    notice='';
    if(result.ok){
      tests=result.data.items;
      notice=indexers
        ? (tests.length?'Indexer tests finished.':'No enabled indexers for this library.')
        : (tests.length?'Client tests finished.':'No enabled clients for this library.');
    }else error=`${result.error} Refresh saved providers to check for recorded observations.`;
    await onrefresh();write='idle';
  }
  function changes():ProviderChanges{
    switch(action){
      case 'add':case 'remove':case 'replace':return {tags:{mode:action,ids:tagIds}};
      case 'priority':return {priority};
      default:return {enabled:action==='enable'};
    }
  }
  async function apply(event:SubmitEvent){
    event.preventDefault();
    if(cannotApply)return;
    if((action==='delete'||action==='replace')&&!confirming){confirming=true;return;}
    const targets=chosen.map(({id,revision})=>({id,revision}));
    const selection={kind:'download_client' as const,media_type:domain,items:targets};
    const patch=changes();
    confirming=false;tests=[];report=[];error='';write='busy';notice='Saving client changes…';
    const result=action==='delete'?await deleteProviders(selection):await updateProviders({...selection,changes:patch});
    notice='';
    if(!result.ok){
      if(!result.status||result.status===408||result.status>=500){
        clear();pending=targets;write='uncertain';error='Save outcome unknown. Check saved clients before making another change.';return;
      }
      error=`${result.error} Review the current client revisions before trying again.`;
    }else{
      clear();
      notice=action==='delete'?'Client configurations deleted. Files and downloads were kept.':'Client changes saved.';
    }
    await onrefresh();write='idle';
  }
  async function checkSaved(){
    if(locked||write!=='uncertain')return;
    write='busy';error='';notice='Checking saved clients…';
    const lines:string[]=[];
    for(const target of pending){
      const result=await getProvider(target.id);
      if(!result.ok){
        if(result.status===404){lines.push(`${target.id}: no longer present.`);continue;}
        write='uncertain';notice='';error=`Save outcome unknown. ${result.error}`;return;
      }
      const client=result.data,scope=client.settings[domain];
      const ids=scope&&'tags' in scope?scope.tags:undefined;
      lines.push(`${client.name}: revision ${target.revision} → ${client.revision}, ${client.enabled?'enabled':'disabled'}, priority ${client.priority}, ${domain} eligibility tag IDs: ${ids?.join(', ')||'none'}.`);
    }
    report=lines;pending=[];
    await onrefresh();write='idle';notice='Saved clients checked. Review the current values. No changes were retried.';
  }
</script>

<svelte:window onbeforeunload={event=>{if(write!=='idle'){event.preventDefault();event.returnValue='';}}}/>
<details class="surface">
  <summary>{tr("Download client actions")}{write==='uncertain'?' · Check pending change':''}</summary>
  <section aria-label={tr("Download client actions")}>
    <div class="actions">
      <label>{tr("Client library")}
        <select disabled={busy} value={domain} onchange={event=>{domain=event.currentTarget.value as MediaDomain;clear();if(tagging)void loadTags();}}>
          <option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option>
        </select>
      </label>
      <button disabled={busy} onclick={()=>testAll(false)}>{tr("Test all enabled clients")}</button>
      <button disabled={busy} onclick={()=>testAll(true)}>{tr("Test all enabled indexers")}</button>
    </div>
    <p>{tr("Tests contact up to 32 enabled providers across all pages. A shared client checks both configured scopes.")}</p>
    {#if locked}<p>{tr("Finish the current provider edit or settings change first.")}</p>{/if}
    {#if notice}<p role="status">{tr(notice)}</p>{/if}
    {#if error}<p role="alert">{tr(error)}</p>{/if}
    {#if write==='uncertain'}<button disabled={locked} onclick={checkSaved}>{tr("Check saved clients")}</button>{/if}
    {#if tests.length}
      <ul aria-label={testIndexers?tr("Indexer test results"):tr("Client test results")}>
        {#each tests as item(item.provider_id)}
          <li>{items.find(p=>p.id===item.provider_id)?.name??item.provider_id} {tr("· revision")} {item.revision}: {item.outcome.status}
            {#if item.outcome.status==='failure'} · {item.outcome.message}
            {:else if item.outcome.status==='changed'} {tr("· Reload this provider before testing again.")}
            {:else if item.outcome.status==='timeout'} {tr("· Check the saved observation before testing again.")}{/if}
          </li>
        {/each}
      </ul>
    {/if}
    {#if report.length}<ul>{#each report as line}<li>{line}</li>{/each}</ul>{/if}
    <form onsubmit={apply} oninput={()=>confirming=false} onchange={()=>confirming=false}>
      <fieldset disabled={busy}>
        <legend>{tr("Change clients on this page")}</legend>
        <label>{tr("Bulk action")}
          <select value={action} onchange={event=>{action=event.currentTarget.value as Action;clear();if(tagging)void loadTags();}}>
            <option value="priority">{tr("Set priority")}</option><option value="enable">{tr("Enable")}</option><option value="disable">{tr("Disable")}</option>
            <option value="add">{tr("Add eligibility tags")}</option><option value="remove">{tr("Remove eligibility tags")}</option>
            <option value="replace">{tr("Replace eligibility tags")}</option><option value="delete">{tr("Delete configurations")}</option>
          </select>
        </label>
        {#if action==='priority'}
          <label>{tr("New client priority")}<input required type="number" min="1" max="100" step="1" bind:value={priority}/></label>
        {:else if tagging}
          <label>{tr("Eligibility tags")}<select multiple bind:value={tagIds} disabled={staleTags||!!tagError}>
            {#each tags as tag(tag.id)}<option value={tag.id}>{tag.label}</option>{/each}
          </select></label>
          {#if loadingTags}<p role="status">{tr("Loading eligibility tags…")}</p>
          {:else if tagError||staleTags}<p role="alert">{tagError||tr('Tag choices have changed.')}</p><button type="button" onclick={loadTags}>{tr("Reload eligibility tags")}</button>
          {:else if !tags.length}<p>{tr("No tags in this library. Create one in Tags.")}</p>{/if}
          <p>{tr("Only the selected library’s tags change.")} {action==='replace'?tr('An empty selection clears all eligibility tags for this library.'):''}</p>
        {/if}
        {#if !tagging&&clients.some(shared)}<p>{tr("Shared clients are unavailable for this action because it would affect both libraries. Edit them individually or choose a tag action.")}</p>{/if}
        {#each clients as client(key(client))}
          <label class="check"><input type="checkbox" value={key(client)} bind:group={selected} disabled={!tagging&&shared(client)}/>{tr("Select")} {client.name} {tr("· revision")} {client.revision}{shared(client)?' · shared':''}</label>
        {:else}<p>{tr("No clients for this library on the current page.")}</p>{/each}
        {#if stale}<p role="alert">{tr("A selected client changed or left this page. Clear the selection and choose again.")}</p><button type="button" onclick={clear}>{tr("Clear selection")}</button>{/if}
        {#if confirming}
          <p role="alert">{action==='delete'?tr('Delete these client configurations and their credentials? Downloads and files will stay in place.'):tr('Replace every eligibility tag for the selected clients in this library?')} {chosen.map(p=>p.name).join(', ')}</p>
          <div class="actions"><button disabled={cannotApply}>{action==='delete'?tr('Confirm delete configurations'):tr('Confirm tag replacement')}</button><button type="button" onclick={()=>confirming=false}>{tr("Cancel")}</button></div>
        {:else}<button disabled={cannotApply}>{tr("Apply to selected clients")}</button>{/if}
      </fieldset>
    </form>
  </section>
</details>

<style>
  summary{cursor:pointer;font-weight:600}
  section,fieldset{display:grid;grid-template-columns:minmax(0,1fr);gap:.75rem;min-width:0;overflow-wrap:anywhere}
  section{margin-block-start:1rem}
  fieldset{margin:0;padding:1rem;border:1px solid #cbd5de}
  legend{font-weight:600}
  p,ul{margin:0;font-size:.9rem}
  label,input,select,form{min-width:0;max-width:100%}
  .check{display:flex;align-items:center;gap:.6rem}
  .check input{width:auto}
  .actions{align-items:end;flex-wrap:wrap}
  button{justify-self:start;max-width:100%}
</style>
