<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { formatSeconds } from './instant';
  import {onMount} from 'svelte';
  import type {Notification,NotificationImplementation,NotificationDelivery,NotificationAuthorization,MediaDomain} from './api.generated';
  import {listNotifications,getNotificationSchema,createNotification,updateNotification,deleteNotification,testNotificationDraft,testSavedNotification,testAllNotifications,listNotificationDeliveries,getNotificationAuthorization,startNotificationAuthorization,pollNotificationAuthorization,cancelNotificationAuthorization,disconnectNotificationAuthorization,completeNotificationAuthorization,appAddress,type SettingsWriteState} from './api';
  import {blankDraft,draftFromNotification,buildInput,describeDelivery,describeTest,describeNotificationAuthorization,describeNotificationSession,notificationGrantLabel,notificationRedirectAnswer,completionNotice,triggersOn,supportedTriggers,SCOPE_DEFS,type NotificationDraft} from './notification-draft';
  import {sessionActive,authorizationPollDelay,secondsLeft,formatCountdown,MAX_AUTH_POLLS} from './import-list-draft';
  import {readback,uncertainFailure,type PendingWrite} from './write-readback';
  import {createTagSections,validDeliveries,validNotifications} from './settings-reads';

  const tr = useTranslation();

  // The tag catalog version comes from Settings -> Tags: a tag created there must reach the
  // scope choices here without a page reload.
  let { tagVersions = {tv:0,movies:0} }: { tagVersions?: Record<MediaDomain, number> } = $props();

  // Optional reads load, fail and retry independently. A failed refresh keeps the last good data
  // (marked stale) instead of claiming that nothing exists.
  let alive=true,deliveryEpoch=0;
  const DELIVERY_LIMIT=10;
  let schema=$state<NotificationImplementation[]>([]),items=$state<Notification[]>([]);
  let tagSections=$state(createTagSections(()=>alive));
  let deliveries=$state({items:[] as NotificationDelivery[],loaded:false,loading:false,error:''});
  let draft=$state<NotificationDraft|null>(null),editing=$state<Notification|null>(null);
  let selectedIds=$state<string[]>([]);
  let bulkEnabled=$state<''|'true'|'false'>('');
  let bulkTagDomain=$state<''|MediaDomain>('');
  let bulkTagMode=$state<'add'|'remove'|'replace'>('add');
  let bulkTagIds=$state<number[]>([]);
  let loading=$state(false),write=$state<SettingsWriteState|'conflict'|'review'>('idle'),error=$state(''),notice=$state(''),testing=$state(false),testNote=$state('');
  // A revision conflict requires a fresh snapshot even though the rejection is definite.
  let pending=$state.raw<PendingWrite|null>(null);
  const inFlight=$derived(write==='busy'||testing);
  const writeLocked=$derived(loading||inFlight||pending!==null);
  const staleEdit=$derived(editing!==null&&!items.some(n=>n.id===editing!.id&&n.revision===editing!.revision));
  const impl=$derived(draft?schema.find(s=>s.implementation===draft!.implementation)??null:null);

  const draftBlocked=$derived(staleEdit||write==='review');

  // Account connection of a saved notification (Trakt device code, X redirect). The server paces
  // device polls; this loop only waits for the time it reports. Every action advances authToken so
  // a stale answer never overwrites what a later action showed.
  let authFor=$state<string|null>(null),auth=$state<NotificationAuthorization|null>(null),authBusy=$state(false),authError=$state(''),authNotice=$state('');
  // X redirects back without this app's session cookie; the answer is relayed from here.
  let authAnswer=$state('');
  let authAt=$state(0),authTick=$state(0),authToken=0,authPaused=false;
  const sleep=(ms:number)=>new Promise<void>(r=>setTimeout(r,ms));
  const authSupported=(n:Notification)=>!!schema.find(s=>s.implementation===n.implementation)?.authorization;
  const authLabel=(id:string)=>notificationGrantLabel(items.find(n=>n.id===id)?.implementation??'');
  const authRemaining=$derived(auth?.session?secondsLeft(auth.session.expires_at,auth.server_time+Math.max(0,authTick-authAt)/1000):0);
  const linkable=(url:string)=>/^https?:\/\//i.test(url);
  $effect(()=>{
    if(!auth||!sessionActive(auth))return;
    const timer=setInterval(()=>{authTick=Date.now();},1000);
    return()=>clearInterval(timer);
  });
  function setAuth(a:NotificationAuthorization) {auth=a;authAt=Date.now();authTick=authAt;}
  function closeAuth() {authToken++;authFor=null;auth=null;authError='';authNotice='';authAnswer='';authPaused=false;}
  async function openAuth(id:string) {
    closeAuth();authFor=id;
    const token=authToken;
    const r=await getNotificationAuthorization(id);
    if(!alive||authFor!==id||authToken!==token)return;
    if(!r.ok){authError=r.error;return;}
    setAuth(r.data);
    if(sessionActive(r.data))void pollAuth(id);
  }
  async function toggleAuth(n:Notification) {
    if(authFor===n.id){closeAuth();return;}
    await openAuth(n.id);
  }
  // The progress line already states denial, expiry and failure; approval also gets a notice.
  async function settled(id:string,a:NotificationAuthorization) {
    authNotice='';
    if(a.state!=='connected'||a.session?.status!=='approved')return;
    await load();
    if(alive&&authFor===id)authNotice=`Connected with ${authLabel(id)}. Deliveries now use this authorization.`;
  }
  async function pollAuth(id:string) {
    const token=++authToken;
    authPaused=false;
    for(let i=0;i<MAX_AUTH_POLLS;i++){
      if(!auth||!sessionActive(auth))return;
      await sleep(authorizationPollDelay(auth));
      if(!alive||authToken!==token||authFor!==id)return;
      if(document.hidden){authPaused=true;return;}
      const r=await pollNotificationAuthorization(id);
      if(!alive||authToken!==token||authFor!==id)return;
      if(!r.ok){authError=`Authorization status could not be checked: ${r.error}`;return;}
      setAuth(r.data);
      if(!sessionActive(r.data)){await settled(id,r.data);return;}
    }
    authError='Stopped checking this authorization. Use "Check approval now" to continue.';
  }
  function onVisibility() {
    if(!document.hidden&&authPaused&&authFor){authPaused=false;void pollAuth(authFor);}
  }
  // A lost answer or 5xx may follow a committed change: show what the server now holds, keeping the error.
  async function rereadAuth(id:string) {
    const token=authToken;
    const r=await getNotificationAuthorization(id);
    if(!alive||authFor!==id||authToken!==token||!r.ok)return;
    setAuth(r.data);
    authError+=' The status below was read again after this failure.';
    if(sessionActive(r.data))void pollAuth(id);
  }
  async function startAuth(n:Notification) {
    if(authBusy)return;
    authBusy=true;authError='';authNotice='';
    // Every section action takes a new generation: a save that reopens the section supersedes it,
    // and a superseded answer neither replaces the newer state nor navigates away.
    const token=++authToken;
    const r=await startNotificationAuthorization(n.id);
    authBusy=false;
    if(!alive||authFor!==n.id||authToken!==token)return;
    if(!r.ok){authError=r.error;if(uncertainFailure(r))await rereadAuth(n.id);return;}
    setAuth(r.data);
    // X: Connect opens the authorization page in this tab; X sends the browser back to the saved
    // callback URL, where this panel completes it. The link stays shown if navigation is refused.
    const url=r.data.session?.verification_url;
    if(r.data.method==='redirect'&&url&&linkable(url)){window.location.assign(url);return;}
    void pollAuth(n.id);
  }
  async function checkAuth(id:string) {
    if(authBusy)return;
    authBusy=true;authError='';
    const r=await pollNotificationAuthorization(id);
    authBusy=false;
    if(!alive||authFor!==id)return;
    if(!r.ok){authError=r.error;return;}
    setAuth(r.data);
    if(sessionActive(r.data)){authNotice='Not approved yet; checking continues.';void pollAuth(id);}
    else await settled(id,r.data);
  }
  async function cancelAuth(id:string) {
    if(authBusy)return;
    authBusy=true;authError='';
    const token=++authToken;
    const r=await cancelNotificationAuthorization(id);
    authBusy=false;
    if(!alive||authFor!==id||authToken!==token)return;
    if(!r.ok){authError=r.error;if(uncertainFailure(r))await rereadAuth(id);return;}
    setAuth(r.data);authNotice='Authorization cancelled. The existing connection, if any, is unchanged.';
  }
  async function disconnectAuth(n:Notification) {
    const label=notificationGrantLabel(n.implementation);
    if(authBusy||!await confirmAction(`Disconnect "${n.name}" from ${label}? Its stored tokens are forgotten here (revoke the app on ${label} to end the grant there).`))return;
    authBusy=true;authError='';
    const token=++authToken;
    const r=await disconnectNotificationAuthorization(n.id);
    authBusy=false;
    if(!alive||authFor!==n.id||authToken!==token){if(alive)await load();return;}
    if(!r.ok){authError=r.error;if(uncertainFailure(r))await rereadAuth(n.id);return;}
    setAuth(r.data);authNotice='Disconnected. Deliveries use the saved static token, if any.';
    await load();
  }
  async function completeAuth(id:string|null,text:string) {
    const answer=notificationRedirectAnswer(text);
    if(!answer){authError='Paste the full address X sent you to; it must contain its code and state.';return;}
    if(authBusy)return;
    authBusy=true;authError='';authNotice='';
    const token=++authToken;
    const r=await completeNotificationAuthorization(answer.state,answer.code);
    authBusy=false;
    if(!alive)return;
    const current=authToken===token;
    // A lost or failed answer may hide a completed grant: an open section reads its status again
    // and the saved list is read again (each notification carries its authorization state); the
    // single-use answer is never sent again.
    if(!r.ok){
      if(id!==null&&authFor===id&&current){authError=r.error;if(uncertainFailure(r))await rereadAuth(id);}
      else{error=r.error;if(uncertainFailure(r))await load();}
      return;
    }
    authAnswer='';
    // The answer's state names its notification, which need not be the open section. A section
    // reopened since (by a save) keeps its newer state; the list is still read again.
    const done=r.data.notification_id;
    if(authFor===done&&current){setAuth(r.data);await settled(done,r.data);if(!authNotice)authNotice=describeNotificationSession(r.data,authLabel(done));return;}
    await load();
    if(!alive)return;
    // An approved answer is reported from the status read after it, not from itself or the list:
    // a save while it was on its way (with or without an open section) may have ended it.
    const after=r.data.session?.status==='approved'?await getNotificationAuthorization(done):null;
    if(!alive)return;
    notice=completionNotice(r.data,after?.ok?after.data:null);
  }
  /** An X redirect that landed on this app: complete it once, then drop it from the address. */
  async function completeFromAddress() {
    if(!notificationRedirectAnswer(location.search))return;
    const text=location.search;
    window.history.replaceState(window.history.state,'',location.pathname+location.hash);
    await completeAuth(null,text);
  }
  const suggestedRedirect=appAddress;
  async function copyCode(code:string) {
    try{await navigator.clipboard.writeText(code);authNotice='Code copied.';}
    catch{authNotice='Copying is not available here; select the code and copy it instead.';}
  }

  async function loadDeliveries() {
    const token=++deliveryEpoch;
    deliveries.loading=true;
    const r=await listNotificationDeliveries(DELIVERY_LIMIT);
    if(!alive||token!==deliveryEpoch)return;
    deliveries.loading=false;
    if(r.ok&&validDeliveries(r.data)){deliveries.items=r.data.items;deliveries.loaded=true;deliveries.error='';}
    else deliveries.error=`Recent deliveries could not be loaded: ${r.ok?'invalid API response.':r.error}`;
  }
  // A plain reload asked for while a load runs (a completed authorization) is queued, not dropped:
  // the running load's older response must not be the last word.
  let reloadQueued=false;
  async function load(target:PendingWrite|null=null) {
    if(loading){if(!target)reloadQueued=true;return;}
    await loadOnce(target);
    while(reloadQueued&&alive&&!loading){reloadQueued=false;await loadOnce(null);}
  }
  async function loadOnce(target:PendingWrite|null) {
    loading=true;error='';
    // Request the saved collection first, ahead of optional reads sharing the same connection pool.
    const required=Promise.all([target?null:getNotificationSchema(),listNotifications()]);
    void tagSections.tv.load();
    void tagSections.movies.load();
    void loadDeliveries();
    const [s,l]=await required;
    if(!alive)return;
    loading=false;
    if(s&&!s.ok){error=s.error;return;}
    if(!l.ok){error=l.error;return;}
    if(!validNotifications(l.data?.items)){error='Saved notifications could not be read: invalid API response.';return;}
    if(s)schema=s.data.items;
    items=l.data.items;
    if(target&&pending===target)reconcile(target);
  }
  // Explicit readback after an unknown write outcome. A failed read keeps the lock and the draft;
  // a complete saved list decides, by stable identity, whether the pending write took effect.
  function reconcile(target:PendingWrite) {
    const found=readback(target,items);
    if(write==='conflict'&&found.kind==='not_applied'){error='The saved revision is still out of date. Reload notifications again.';return;}
    pending=null;write='idle';error='';testNote='';
    if(target.kind==='create'){
      if(found.kind==='unconfirmed')notice=`Notification "${found.item.name}" exists. We can’t confirm this draft created it. Your draft is kept. Choose Cancel to discard it and review the saved notification.`;
      else if(found.kind==='possible_rename'){write='review';notice=`A new notification may be "${target.name}" under another name. Copy any edits you need, then choose Cancel to review the saved notifications before adding another.`;}
      else if(found.kind==='not_applied'&&found.item)notice=`The notification name "${target.name}" is already in use. Your draft is kept; choose another name before saving.`;
      else notice=`No saved notification is named "${target.name}". Your draft is kept; review it and save again.`;
    }else if(target.kind==='update'){
      if(found.kind==='not_applied'){if(draft)editing=found.item;notice=draft?`Saved notification "${target.name}" is unchanged. Your edits are kept; review them and save again.`:`Saved notification "${target.name}" is unchanged. Review the saved notifications before editing again.`;}
      else notice=found.kind==='missing'?`Notification "${target.name}" no longer exists.`:`Notification "${found.item?.name??target.name}" has a newer saved revision. We can’t confirm your changes were saved.`;
    }else notice=found.kind==='applied'?`Notification "${target.name}" was deleted.`:`Notification "${target.name}" still exists; it was not deleted.`;
  }
  // A catalog refresh must not replace a pending readback or clear its error.
  let seenTagVersions:{tv:number,movies:number}|null=null;
  $effect(()=>{
    const tv=tagVersions.tv,movies=tagVersions.movies;
    if(!seenTagVersions){seenTagVersions={tv,movies};return;}
    if(tv!==seenTagVersions.tv)void tagSections.tv.load();
    if(movies!==seenTagVersions.movies)void tagSections.movies.load();
    seenTagVersions={tv,movies};
  });
  function startAdd(name:string) {
    const found=schema.find(s=>s.implementation===name);
    if(!found||writeLocked)return;
    editing=null;draft=blankDraft(found);notice='';error='';testNote='';
  }
  function startEdit(n:Notification) {
    const found=schema.find(s=>s.implementation===n.implementation);
    if(!found||writeLocked)return;
    editing=n;draft=draftFromNotification(n,found);notice='';error='';testNote='';
  }
  function cancel() {if(writeLocked)return;write='idle';draft=null;editing=null;notice='';error='';testNote='';}
  function built() {
    if(!draft||!impl)return null;
    const input=buildInput(draft,impl,editing?.secrets_configured??[]);
    if(!input.ok){error=input.error;return null;}
    return input.data;
  }
  function scriptWarning(n:Notification) {
    if(n.script_warning==='script_not_allowed')return 'This server holds deliveries until you add the exact script path to HRRDARR_ALLOWED_SCRIPT_PATHS and restart the server.';
    if(n.script_warning==='script_unavailable')return 'This server cannot verify an executable file at the script path. Check the file and permissions before testing.';
    return '';
  }

  async function save() {
    if(!draft||writeLocked||draftBlocked)return;
    const input=built();
    if(!input)return;
    const target:PendingWrite=editing?{kind:'update',id:editing.id,name:editing.name,revision:editing.revision}:{kind:'create',name:input.name,existingIds:items.map(n=>n.id)};
    write='busy';error='';notice='';
    // A save can end the authorization of the open section, so section actions still in flight are
    // superseded before it is sent, not once the list has been read again: a late start must not
    // open X with an authorization the save ended. A failed save reads the section again.
    const reopen=editing&&authFor===editing.id?editing.id:null;
    if(reopen)authToken++;
    const result=editing?await updateNotification(editing.id,input):await createNotification(input);
    if(!alive)return;
    if(!result.ok&&reopen&&authFor===reopen)void openAuth(reopen);
    if(!result.ok){
      if(target.kind==='update'&&result.code==='notification_revision_conflict'){
        pending=target;write='conflict';await load(target);return;
      }
      if(uncertainFailure(result)){pending=target;write='uncertain';}else write='idle';
      error=result.error;return;
    }
    write='idle';notice=`Notification "${result.data.name}" saved. ${scriptWarning(result.data)}`.trim();draft=null;editing=null;
    // A saved application change ends the connection, so an open Authorization panel rereads it.
    const saved=result.data.id;
    await load();
    if(alive&&authFor===saved)await openAuth(saved);
  }
  async function runTest() {
    if(!draft||writeLocked||draftBlocked)return;
    const input=built();
    if(!input)return;
    testing=true;error='';testNote='';
    const result=await testNotificationDraft({draft:input,...(editing?{existing_id:editing.id}:{})});
    if(!alive)return;
    testing=false;
    if(!result.ok){error=result.error;return;}
    testNote=describeTest(result.data);
  }
  async function testAll() {
    if(writeLocked)return;
    testing=true;error='';notice=tr('Testing enabled notifications…');
    const result=await testAllNotifications();
    if(!alive)return;
    testing=false;notice='';
    if(!result.ok){error=result.error;return;}
    notice=result.data.items.map(item=>`${item.name}: ${describeTest(item)}`).join(' · ') || tr('No enabled notifications.');
  }
  async function testSaved(n:Notification) {
    if(writeLocked)return;
    testing=true;error='';notice='';
    const result=await testSavedNotification(n.id);
    if(!alive)return;
    testing=false;
    if(!result.ok){error=result.error;return;}
    notice=`${n.name}: ${describeTest(result.data)}`;
  }
  async function remove(n:Notification) {
    if(writeLocked||!await confirmAction(`Delete notification "${n.name}"? Pending deliveries for it are discarded.`))return;
    write='busy';error='';notice='';
    const result=await deleteNotification(n.id);
    if(!alive)return;
    if(!result.ok){
      if(uncertainFailure(result)){pending={kind:'delete',id:n.id,name:n.name};write='uncertain';}else write='idle';
      error=result.error;return;
    }
    write='idle';
    notice=`Notification "${n.name}" deleted.`;await load();
  }
  function toggleTag(list:number[],id:number) {return list.includes(id)?list.filter(t=>t!==id):[...list,id];}
  function summary(n:Notification) {
    const parts=[];
    if(n.tv)parts.push(`TV ${triggersOn(n.tv.triggers as Record<string,boolean>)} triggers${n.tv.tag_ids.length?`, ${n.tv.tag_ids.length} tags`:''}`);
    if(n.movies)parts.push(`Movies ${triggersOn(n.movies.triggers as Record<string,boolean>)} triggers${n.movies.tag_ids.length?`, ${n.movies.tag_ids.length} tags`:''}`);
    return parts.join('; ');
  }
  function toggleSelect(id:string){selectedIds=selectedIds.includes(id)?selectedIds.filter(x=>x!==id):[...selectedIds,id];}
  function toggleBulkTag(id:number){bulkTagIds=bulkTagIds.includes(id)?bulkTagIds.filter(x=>x!==id):[...bulkTagIds,id];}
  const selectedNotifications=$derived(items.filter(n=>selectedIds.includes(n.id)));
  const bulkReady=$derived(selectedNotifications.length>0&&(bulkEnabled!==''||(bulkTagDomain!==''&&(bulkTagMode==='replace'||bulkTagIds.length>0))));
  async function applyBulk(){
    if(writeLocked||!bulkReady)return;
    write='busy';error='';notice='';
    let updated=0;
    for(const item of selectedNotifications){
      const nextTv=item.tv?{...item.tv}:null;
      const nextMovies=item.movies?{...item.movies}:null;
      const applyTags=(current:number[])=>bulkTagMode==='replace'?[...bulkTagIds]:bulkTagMode==='add'?[...new Set([...current,...bulkTagIds])]:current.filter(id=>!bulkTagIds.includes(id));
      if(bulkTagDomain==='tv'&&nextTv)nextTv.tag_ids=applyTags(nextTv.tag_ids);
      if(bulkTagDomain==='movies'&&nextMovies)nextMovies.tag_ids=applyTags(nextMovies.tag_ids);
      const r=await updateNotification(item.id,{
        name:item.name,
        implementation:item.implementation,
        enabled:bulkEnabled===''?item.enabled:bulkEnabled==='true',
        settings:item.settings,
        secrets:{},
        tv:nextTv??undefined,
        movies:nextMovies??undefined,
        revision:item.revision,
      });
      if(!alive)return;
      if(!r.ok){
        const message=`Stopped after ${updated} of ${selectedNotifications.length} notifications (${item.name}): ${r.error}`;
        if(r.code==='notification_revision_conflict'){
          const target:PendingWrite={kind:'update',id:item.id,revision:item.revision,name:item.name};
          pending=target;write='conflict';error=message;
          await load(target);
          return;
        }
        if(uncertainFailure(r)){
          pending={kind:'update',id:item.id,revision:item.revision,name:item.name};
          write='uncertain';error=message;
          return;
        }
        write='idle';
        error=message;
        await load();
        return;
      }
      updated++;
    }
    write='idle';
    selectedIds=[];bulkEnabled='';bulkTagDomain='';bulkTagIds=[];
    await load();
    if(alive&&!error)notice=`Updated ${updated} selected ${updated===1?'notification':'notifications'}.`;
  }
  onMount(()=>{
    void load();
    void completeFromAddress();
    document.addEventListener('visibilitychange',onVisibility);
    return()=>{alive=false;document.removeEventListener('visibilitychange',onVisibility);};
  });
</script>
<section aria-label={tr("Notifications")} aria-busy={loading||inFlight}>
  <h2>Connect (notifications)</h2>
  <p>{tr("Notifications and media-server updates are sent from the durable event outbox, with retries. Secrets are write-only: they are stored encrypted and never shown again.")}</p>
  {#if loading}<p role="status">{tr("Loading notifications…")}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if staleEdit}<p role="alert">{tr("This draft is out of date. Copy any edits you want to keep, then choose Cancel to return to the saved notifications.")}</p>{/if}
  {#if pending}
    <div role="alert">
      <p>{write==='conflict'?tr('The notification changed elsewhere. Reload to get the current revision.'):tr('Write outcome unknown. Reload before another write.')}{draft?' Your draft is kept.':''}</p>
      <button type="button" disabled={loading||inFlight} onclick={()=>void load(pending)}>{tr("Reload notifications")}</button>
    </div>
  {/if}
  {#if !draft}
    <button disabled={writeLocked||!items.some(item=>item.enabled)} onclick={testAll}>{tr('Test all enabled notifications')}</button>
    <ul class="notification-list" aria-label={tr("Configured notifications")}>
      {#each items as n (n.id)}
        <li>
          <input type="checkbox" aria-label={tr('Select notification {0}', { 0: n.name })} checked={selectedIds.includes(n.id)} disabled={writeLocked} onchange={()=>toggleSelect(n.id)} />
          <strong>{n.name}</strong> <span>{schema.find(s=>s.implementation===n.implementation)?.label??n.implementation}</span>
          <span>{n.enabled?tr('Enabled'):tr('Disabled')}</span> <span>{summary(n)}</span>
          <button disabled={writeLocked} onclick={()=>startEdit(n)} aria-label={tr('Edit {0}', { 0: n.name })}>{tr("Edit")}</button>
          <button disabled={writeLocked} onclick={()=>testSaved(n)} aria-label={tr('Test {0}', { 0: n.name })}>{tr("Test")}</button>
          {#if authSupported(n)}<button type="button" aria-expanded={authFor===n.id} onclick={()=>toggleAuth(n)} aria-label={tr('Authorization {0}', { 0: n.name })}>{tr("Authorization")}</button>{/if}
          <button disabled={writeLocked} onclick={()=>remove(n)} aria-label={tr('Delete {0}', { 0: n.name })}>{tr("Delete")}</button>
          {#if n.script_warning}<p role="alert">{n.name}: {scriptWarning(n)}</p>{/if}
          {#if n.held_count!=null}
            <p>{tr("Held deliveries:")} {n.held_count}{#if n.oldest_held_at!=null} {tr("(oldest")} {formatSeconds(n.oldest_held_at)}){/if}</p>
          {/if}
          {#if n.authorization==='reconnect_required'}<p role="alert">{n.name}: the {notificationGrantLabel(n.implementation)} {tr("connection must be renewed; deliveries fail until it is connected again.")}</p>{/if}
          {#if authFor===n.id}
            <div role="group" aria-label={tr('Authorization for {0}', { 0: n.name })} class="sub" aria-busy={authBusy}>
              {#if authError}<p role="alert" aria-label={tr("Authorization error")}>{authError}</p>{/if}
              {#if !auth&&!authError}<p role="status">{tr("Loading authorization…")}</p>{/if}
              {#if auth}
                <p role="status" aria-label={tr('Authorization status {0}', { 0: n.name })}>{describeNotificationAuthorization(auth,authLabel(n.id))}</p>
                {#if auth.session&&sessionActive(auth)&&auth.method==='redirect'}
                  <div class="device">
                    <p>{#if linkable(auth.session.verification_url)}<a href={auth.session.verification_url} target="_blank" rel="noopener noreferrer">{tr("Approve access on X (opens a new tab)")}</a>{/if}{tr(". X then sends you to the callback URL saved on this notification. If that is this app, it completes the authorization there; otherwise paste the full address you were sent to:")}</p>
                    <form class="code-row" onsubmit={e=>{e.preventDefault();void completeAuth(n.id,authAnswer);}}>
                      <label>{tr("Address after approval")}<input type="url" autocomplete="off" spellcheck="false" maxlength="4096" bind:value={authAnswer} aria-describedby={`auth-expiry-${n.id}`}/></label>
                      <button type="submit" disabled={authBusy||!authAnswer.trim()}>{tr("Complete authorization")}</button>
                    </form>
                    <p id={`auth-expiry-${n.id}`}>This authorization can be completed for <span class="countdown">{formatCountdown(authRemaining)}</span>{tr(", once. X accepts its code for 30 seconds after approval.")}</p>
                  </div>
                {:else if auth.session&&sessionActive(auth)&&n.implementation==='plex'}
                  {#if auth.session.verification_url.startsWith('https://app.plex.tv/auth#?')}
                    <div class="device">
                      <p><a href={auth.session.verification_url} target="_blank" rel="noopener noreferrer">{tr("Sign in on Plex.tv (opens a new tab)")}</a>{tr(", then return here. Only approve if you trust the server at")} {n.settings.url}.</p>
                      <p>{tr("The link expires in")} <span class="countdown">{formatCountdown(authRemaining)}</span>{tr(". Approval is checked every")} {auth.session.interval_seconds} s.</p>
                    </div>
                  {:else}
                    <p role="alert">{tr("Invalid Plex.tv sign-in link. Cancel and reconnect.")}</p>
                  {/if}
                {:else if auth.session&&sessionActive(auth)}
                  <div class="device">
                    <p>{tr("Open")} {#if linkable(auth.session.verification_url)}<a href={auth.session.verification_url} target="_blank" rel="noopener noreferrer">{auth.session.verification_url}</a>{:else}{auth.session.verification_url}{/if} {tr("on any device, sign in to Trakt and enter this code:")}</p>
                    <p class="code-row"><code class="user-code" aria-label={tr("Trakt user code")}>{auth.session.user_code}</code>
                      <button type="button" onclick={()=>copyCode(auth!.session!.user_code)}>{tr("Copy code")}</button></p>
                    <p>{tr("The code expires in")} <span class="countdown">{formatCountdown(authRemaining)}</span>{tr(". Approval is checked every")} {auth.session.interval_seconds} s.</p>
                  </div>
                {/if}
                {#if auth.session&&describeNotificationSession(auth,authLabel(n.id))}<p role="status" aria-label={tr('Authorization progress {0}', { 0: n.name })}>{describeNotificationSession(auth,authLabel(n.id))}</p>{/if}
                <div class="actions">
                  {#if sessionActive(auth)}
                    {#if auth.method!=='redirect'}<button type="button" disabled={authBusy} onclick={()=>checkAuth(n.id)}>{tr("Check approval now")}</button>{/if}
                    <button type="button" disabled={authBusy} onclick={()=>cancelAuth(n.id)}>{tr("Cancel authorization")}</button>
                  {:else}
                    <button type="button" disabled={authBusy} onclick={()=>startAuth(n)}>{auth.state==='none'?`Connect with ${authLabel(n.id)}`:`Reconnect with ${authLabel(n.id)}`}</button>
                  {/if}
                  {#if auth.state!=='none'}<button type="button" disabled={authBusy} onclick={()=>disconnectAuth(n)}>{tr("Disconnect")}</button>{/if}
                </div>
                {#if authNotice}<p role="status" aria-label={tr("Authorization notice")}>{authNotice}</p>{/if}
              {/if}
            </div>
          {/if}
        </li>
      {:else}
        {#if !loading}<li>{tr("No notifications are configured.")}</li>{/if}
      {/each}
    </ul>
    {#if selectedNotifications.length}
      <fieldset disabled={writeLocked} aria-label="Bulk edit notifications">
        <legend>{tr("Bulk edit (")}{selectedNotifications.length} selected)</legend>
        <label>{tr("Enabled state")}
          <select aria-label={tr("Bulk enabled state")} bind:value={bulkEnabled}>
            <option value="">{tr("Keep current")}</option>
            <option value="true">{tr("Enable selected")}</option>
            <option value="false">{tr("Disable selected")}</option>
          </select>
        </label>
        <label>{tr("Tag domain")}
          <select aria-label={tr("Bulk tag domain")} bind:value={bulkTagDomain} onchange={()=>{bulkTagIds=[];}}>
            <option value="">{tr("Do not change tags")}</option>
            <option value="tv">{tr("TV scope tags")}</option>
            <option value="movies">Movies scope tags</option>
          </select>
        </label>
        {#if bulkTagDomain}
          <label>{tr("Tag action")}
            <select aria-label={tr("Bulk tag action")} bind:value={bulkTagMode}>
              <option value="add">{tr("Add tags")}</option>
              <option value="remove">{tr("Remove tags")}</option>
              <option value="replace">{tr("Replace tags")}</option>
            </select>
          </label>
          <div role="group" aria-label={tr('Bulk {0} tags', { 0: bulkTagDomain })}>
            {#each tagSections[bulkTagDomain].items as t (t.id)}
              <label class="inline"><input type="checkbox" checked={bulkTagIds.includes(t.id)} onchange={()=>toggleBulkTag(t.id)} /> {t.label}</label>
            {/each}
          </div>
        {/if}
        <div class="actions">
          <button type="button" class="primary" disabled={!bulkReady} onclick={applyBulk}>{tr("Apply to selected notifications")}</button>
          <button type="button" onclick={()=>{selectedIds=[];bulkEnabled='';bulkTagDomain='';bulkTagIds=[];}}>{tr("Clear selection")}</button>
        </div>
      </fieldset>
    {/if}
    <label>{tr("Add notification")}
      <select disabled={writeLocked} onchange={e=>{if(e.currentTarget.value)startAdd(e.currentTarget.value);}} aria-label={tr("Add notification")}>
        <option value="">{tr("Choose an implementation…")}</option>
        {#each schema as s (s.implementation)}<option value={s.implementation}>{s.label}</option>{/each}
      </select>
    </label>
    <section aria-label={tr("Recent deliveries")}>
      <h3>{tr("Recent deliveries")}</h3>
      {#if deliveries.error}
        <div role="alert">
          <p>{deliveries.error}{deliveries.loaded?' Showing deliveries loaded earlier.':''}</p>
          <button type="button" disabled={deliveries.loading} onclick={()=>void loadDeliveries()}>{tr("Retry recent deliveries")}</button>
        </div>
      {/if}
      {#if deliveries.loaded}
        <ul>{#each deliveries.items as d (d.id)}<li>{describeDelivery(d)}</li>{:else}{#if !deliveries.error}<li>{tr("No deliveries yet.")}</li>{/if}{/each}</ul>
      {:else if deliveries.loading}<p role="status">{tr("Loading recent deliveries…")}</p>{/if}
    </section>
  {:else if impl}
    <form onsubmit={e=>{e.preventDefault();void save();}} aria-label={editing?`Edit ${editing.name}`:`Add ${impl.label}`}>
      <fieldset disabled={writeLocked}>
        <legend>{editing?tr('Edit'):tr('Add')} {impl.label}</legend>
        <p>{impl.description}</p>
        <label>{tr("Name")}<input bind:value={draft.name} autocomplete="off" required/></label>
        <label class="inline"><input type="checkbox" bind:checked={draft.enabled}/> {tr("Enabled")}</label>
        {#each impl.fields as f (f.name)}
          {#if f.secret}
            <label>{f.label}{f.required?' *':''}
              {#if f.name==='headers'}
                <textarea rows="3" autocomplete="off" spellcheck="false" placeholder={editing?.secrets_configured.includes(f.name)?tr('Configured (leave blank to keep)'):tr('X-Api-Key: value')} bind:value={draft.secrets[f.name]}></textarea>
              {:else}
                <input type="password" autocomplete="new-password" placeholder={editing?.secrets_configured.includes(f.name)?tr('Configured (leave blank to keep)'):''} bind:value={draft.secrets[f.name]}/>
              {/if}
            </label>
            {#if editing?.secrets_configured.includes(f.name)&&!f.required}<label class="inline"><input type="checkbox" checked={draft.cleared.includes(f.name)} onchange={()=>draft!.cleared=draft!.cleared.includes(f.name)?draft!.cleared.filter(c=>c!==f.name):[...draft!.cleared,f.name]}/> {tr("Clear")} {f.label}</label>{/if}
          {:else if f.kind==='boolean'}
            <label class="inline"><input type="checkbox" checked={draft.settings[f.name]===true} onchange={e=>draft!.settings[f.name]=e.currentTarget.checked}/> {f.label}</label>
          {:else if f.kind==='text' && f.options.length}
            {@const selected = String(draft.settings[f.name] ?? '').split(',').map(s => s.trim()).filter(Boolean)}
            <fieldset class="embed-fields">
              <legend>{f.label}</legend>
              {#each f.options as option (option)}
                <label class="inline"><input type="checkbox" checked={selected.includes(option)}
                  onchange={e => draft!.settings[f.name] = (e.currentTarget.checked ? [...selected, option] : selected.filter(v => v !== option)).join(',')}/>
                  {option.replaceAll('_', ' ')}
                </label>
              {/each}
            </fieldset>
          {:else if f.kind==='select'}
            <label>{f.label}<select bind:value={draft.settings[f.name]}>{#each f.options as o (o)}<option value={o}>{o}</option>{/each}</select></label>
          {:else if f.kind==='number'}
            <label>{f.label}{f.required?' *':''}<input type="number" min={f.min??undefined} max={f.max??undefined} step="1" bind:value={draft.settings[f.name]}/></label>
          {:else}
            <label>{f.label}{f.required?' *':''}<input type="text" autocomplete="off" spellcheck="false" bind:value={draft.settings[f.name]}/></label>
          {/if}
          {#if f.help}<small>{f.help}</small>{/if}
          {#if impl.implementation==='twitter'&&f.name==='redirect_uri'&&draft.settings.redirect_uri!==suggestedRedirect()}
            <button type="button" onclick={()=>{if(draft)draft.settings.redirect_uri=suggestedRedirect();}}>{tr("Use")} {suggestedRedirect()}</button>
          {/if}
        {/each}
        {#each SCOPE_DEFS as {key,label,defs} (key)}
          {#if impl.domains.includes(key as 'tv'|'movies')}
            {@const scope=key==='tv'?draft.tv:draft.movies}
            {@const tagSection=tagSections[key as MediaDomain]}
            {@const missing=tagSection.missingIds(scope.tagIds)}
            <fieldset class="scope" aria-label={tr('{0} scope', { 0: label })}>
              <legend><label class="inline"><input type="checkbox" bind:checked={scope.on}/> {label}</label></legend>
              {#if scope.on}
                {#each supportedTriggers(defs,key==='tv'?impl.tv_events:impl.movie_events) as def (def.key)}
                  <label class="inline"><input type="checkbox" checked={(scope.triggers as Record<string,boolean>)[def.key]===true} onchange={e=>(scope.triggers as Record<string,boolean>)[def.key]=e.currentTarget.checked}/> {def.label}</label>
                {/each}
                <div role="group" aria-label={tr('{0} tags', { 0: label })}>
                  <small>{tr("Tags (none means all")} {key==='tv'?'series':'movies'})</small>
                  {#if tagSection.error}
                    <div role="alert">
                      <p>{tagSection.error}{tagSection.loaded?' Showing the tags loaded earlier.':''}</p>
                      <button type="button" disabled={tagSection.loading} onclick={()=>void tagSection.load()}>{tr("Retry")} {key==='tv'?tr('TV'):'movie'} {tr("tags")}</button>
                    </div>
                  {/if}
                  {#if missing.length}<p>{missing.length} {tr("selected tag")}{missing.length===1?' is':'s are'} {tr("kept unchanged. IDs:")} {missing.join(', ')}.</p>{/if}
                  {#if tagSection.loaded}
                    {#each tagSection.items as t (t.id)}
                      <label class="inline"><input type="checkbox" checked={scope.tagIds.includes(t.id)} onchange={()=>scope.tagIds=toggleTag(scope.tagIds,t.id)}/> {t.label}</label>
                    {:else}{#if !tagSection.error}<small>No {label} {tr("tags exist.")}</small>{/if}{/each}
                  {:else if tagSection.loading}<small role="status">{tr("Loading")} {label} {tr("tags…")}</small>{/if}
                </div>
              {/if}
            </fieldset>
          {/if}
        {/each}
        <div class="actions">
          <button aria-keyshortcuts="Control+s Meta+s" type="submit" disabled={draftBlocked}>{tr("Save")}</button>
          <button type="button" disabled={draftBlocked} onclick={runTest}>{tr("Test")}</button>
          <button type="button" onclick={cancel}>{tr("Cancel")}</button>
        </div>
        {#if testing}<p role="status">{tr("Sending test…")}</p>{/if}
        {#if testNote}<p role="status" aria-label={tr("Test result")}>{testNote}</p>{/if}
      </fieldset>
    </form>
  {/if}
</section>
<style>
  .embed-fields{grid-template-columns:repeat(auto-fit,minmax(min(100%,10rem),1fr))}
  section{margin-top:1.5rem}fieldset{display:grid;gap:.6rem;margin-top:1rem;border:1px solid #cbd5de;padding:1rem;min-width:0}label{display:grid;gap:.2rem}label.inline{display:flex;gap:.4rem;align-items:center}input[type=text],input[type=password],input[type=number],select{max-width:40rem;box-sizing:border-box}[role=alert]{border-left:3px solid #a12637;padding-left:.75rem;color:var(--danger, #a12637)}button{min-height:2.5rem}.notification-list li{margin:.4rem 0}.notification-list span{color:var(--muted, #5b6e7c);margin:0 .4rem}.actions{display:flex;gap:.6rem}.sub{border-left:3px solid #cbd5de;padding-left:.75rem;margin:.5rem 0}.code-row{display:flex;gap:.6rem;align-items:center}.user-code{font-size:1.4rem;letter-spacing:.1em}
</style>
