<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import {startTmdbGrant,createTmdbList,loadTmdbLists,type TmdbListChoice,appAddress} from './api';
  import {onMount} from 'svelte';
  import {loadPeerChoices,type PeerChoices} from './api';
  import ListCleanup from './ListCleanup.svelte';
  import ImportListsBulk from './ImportListsBulk.svelte';

  const tr = useTranslation();
  let cleanupFor=$state<string|null>(null);
  import type {ImportList,ImportListImplementation,ImportListRun,ImportListItem,ImportListExclusion,MediaDomain,QualityProfileSummary,RootFolder,ImportListAuthorization} from './api.generated';
  import {listImportLists,getImportListSchema,createImportList,updateImportList,deleteImportList,testImportListDraft,testSavedImportList,syncImportList,syncAllImportLists,resumeImportListRun,listImportListRuns,listImportListItems,listImportListExclusions,addImportListExclusion,deleteImportListExclusion,bulkDeleteImportListExclusions,listQualityProfiles,listRootFolders,IMPORT_LIST_ITEM_STATES,IMPORT_LIST_MAX_BULK_DELETE,getImportListAuthorization,startImportListAuthorization,pollImportListAuthorization,cancelImportListAuthorization,disconnectImportListAuthorization,completeImportListAuthorization,type SettingsWriteState,type Result} from './api';
  import {blankDraft,draftFromList,buildInput,minimumInterval,fieldApplies,fieldOptions,targetIdLabel,buildExclusion,describeTest,describeRun,describeError,describeSearch,isRunActive,isRunResumable,pollDelay,MAX_POLLS,formatTime,listStatus,monitorOptions,domainFields,supportedDomains,withDomain,pageCount,legacyAiringNote,SERIES_TYPES,AVAILABILITIES,DOMAIN_LABELS,ITEM_STATE_LABELS,describeAuthorization,describeSession,sessionActive,grantLabel,redirectAnswer,completionInSection,authorizationPollDelay,secondsLeft,formatCountdown,MAX_AUTH_POLLS,type ImportListDraft} from './import-list-draft';
  import {readback,uncertainFailure,type PendingWrite} from './write-readback';
  import {bulkReadback,describeBulkReadback,type BulkPending} from './import-list-bulk';
  import {createTagSections,validImportLists} from './settings-reads';

  const PAGE=25,LOOKUP_MAX_PAGES=20,RUN_HISTORY=10;
  type Lookups={profiles:Record<MediaDomain,QualityProfileSummary[]>;roots:Record<MediaDomain,RootFolder[]>};

  let schema=$state<ImportListImplementation[]>([]),lists=$state<ImportList[]>([]);
  let lookups=$state<Lookups>({profiles:{tv:[],movies:[]},roots:{tv:[],movies:[]}});
  let draft=$state<ImportListDraft|null>(null),editing=$state<ImportList|null>(null);
  let pickImpl=$state(''),pickMedia=$state<MediaDomain>('tv');
  let lookupsReady=$state(false),loading=$state(false),write=$state<SettingsWriteState|'conflict'|'review'>('idle'),error=$state(''),notice=$state(''),testing=$state(false),testNote=$state(''),lookupError=$state('');
  let runs=$state<Record<string,ImportListRun>>({}),runErrors=$state<Record<string,string>>({});
  let historyFor=$state<string|null>(null),history=$state<ImportListRun[]>([]),historyError=$state('');
  let itemsFor=$state<ImportList|null>(null),itemState=$state(''),itemPage=$state(0),itemRows=$state<ImportListItem[]>([]),itemTotal=$state(0),itemsLoading=$state(false),itemsError=$state('');
  let exFilter=$state<''|MediaDomain>(''),exPage=$state(0),exRows=$state<ImportListExclusion[]>([]),exTotal=$state(0),exLoading=$state(false),exError=$state(''),exNotice=$state(''),exSelected=$state<number[]>([]),exBusy=$state(false);
  let exAdd=$state({media:'tv' as MediaDomain,id:'',title:'',year:''});
  let exLoaded=$state(false),refreshPending=$state(false);
  let selected=$state<string[]>([]),bulkOpen=$state(false);
  // A revision conflict requires a fresh snapshot even though the rejection is definite.
  let pending=$state.raw<PendingWrite|BulkPending|null>(null);
  let bulkBusy=$state(false);
  let authFor=$state<string|null>(null),auth=$state<ImportListAuthorization|null>(null),authBusy=$state(false),authError=$state(''),authNotice=$state('');
  // MyAnimeList redirects back without this app's session cookie; the answer is relayed from here.
  let authAnswer=$state('');
  // Countdown clock: the server time a status reported and the client time it arrived.
  let authAt=$state(0),authTick=$state(0);
  let alive=true,itemVersion=0,exVersion=0,listVersion=0,lookupVersion=0,authToken=0,authPaused=false;
  let tagSections=$state(createTagSections(()=>alive));
  const pollTokens=new Map<string,number>(),paused=new Set<string>();
  const inFlight=$derived(write==='busy'||testing||bulkBusy);
  const writeLocked=$derived(loading||inFlight||pending!==null);
  const staleEdit=$derived(editing!==null&&!lists.some(l=>l.id===editing!.id&&l.revision===editing!.revision));
  const draftBlocked=$derived(staleEdit||write==='review');
  const impl=$derived(draft?schema.find(s=>s.implementation===draft!.implementation)??null:null);
  const pickable=$derived(schema.find(s=>s.implementation===pickImpl)??null);
  const sleep=(ms:number)=>new Promise<void>(r=>setTimeout(r,ms));
  const implLabel=(name:string)=>schema.find(s=>s.implementation===name)?.label??name;
  const authSupported=(l:ImportList)=>!!schema.find(s=>s.implementation===l.implementation)?.authorization;
  const authLabel=(id:string)=>grantLabel(lists.find(l=>l.id===id)?.implementation??'');
  const authRemaining=$derived(auth?.session?secondsLeft(auth.session.expires_at,auth.server_time+Math.max(0,authTick-authAt)/1000):0);
  const linkable=(url:string)=>/^https?:\/\//i.test(url);
  const selectedLists=$derived(lists.filter(l=>selected.includes(l.id)));
  const bulkDomain=$derived.by(()=>{const d=new Set(selectedLists.map(l=>l.media_type));return d.size===1?[...d][0]:null;});
  const listMinimum=(l:ImportList)=>{const s=schema.find(x=>x.implementation===l.implementation);return s?minimumInterval(s,l.settings,l.media_type):5;};
  function toggleSelected(id:string,on:boolean){selected=on?[...selected,id]:selected.filter(x=>x!==id);if(!selected.length)bulkOpen=false;}
  function bulkFinished(message:string){bulkOpen=false;selected=[];notice=message;void load();}
  $effect(()=>{
    if(!auth||!sessionActive(auth))return;
    const timer=setInterval(()=>{authTick=Date.now();},1000);
    return()=>clearInterval(timer);
  });

  async function loadAll<T extends {id:number}>(fetchPage:(offset:number)=>Promise<Result<{items:T[];total:number;offset:number}>>):Promise<Result<T[]>> {
    const out:T[]=[],seen=new Set<number>();
    for(let i=0;i<LOOKUP_MAX_PAGES;i++){
      const r=await fetchPage(out.length);
      if(!r.ok)return r;
      const page=r.data;
      if(!Array.isArray(page?.items)||page.offset!==out.length||!Number.isSafeInteger(page.total)||out.length+page.items.length>page.total)
        return {ok:false,error:'Invalid lookup page.'};
      for(const row of page.items){
        if(!Number.isSafeInteger(row?.id)||row.id<=0||seen.has(row.id))return {ok:false,error:'Invalid or repeated lookup ID.'};
        seen.add(row.id);out.push(row);
      }
      if(out.length===page.total)return {ok:true,data:out};
      if(!page.items.length)break;
    }
    return {ok:false,error:'The lookup returned an incomplete collection.'};
  }
  async function loadLookups() {
    const version=++lookupVersion;
    lookupError='';
    const [pt,pm,rt,rm]=await Promise.all([
      loadAll(o=>listQualityProfiles('tv',o)),loadAll(o=>listQualityProfiles('movies',o)),
      loadAll(o=>listRootFolders('tv',o)),loadAll(o=>listRootFolders('movies',o))]);
    if(!alive||version!==lookupVersion)return;
    lookupsReady=true;
    const bad=[pt,pm,rt,rm].find(r=>!r.ok);
    if(bad&&!bad.ok)lookupError=`Profiles or root folders could not be loaded: ${bad.error}`;
    lookups={
      profiles:{tv:pt.ok?pt.data:[],movies:pm.ok?pm.data:[]},
      roots:{tv:rt.ok?rt.data:[],movies:rm.ok?rm.data:[]},
    };
  }
  async function loadLists():Promise<boolean> {
    refreshPending=false;
    const version=++listVersion;
    const l=await listImportLists();
    if(!alive||version!==listVersion)return false;
    if(!l.ok){error=l.error;return false;}
    if(!validImportLists(l.data?.items)){error='Saved import lists could not be read: invalid API response.';return false;}
    lists=l.data.items;
    return true;
  }
  async function load(target:PendingWrite|BulkPending|null=null) {
    if(loading)return;
    loading=true;error='';
    if(!target){
      const s=await getImportListSchema();
      if(!alive)return;
      if(!s.ok){loading=false;error=s.error;return;}
      schema=s.data.items;
      if(!pickImpl&&schema[0]){pickImpl=schema[0].implementation;pickMedia=supportedDomains(schema[0])[0]??'tv';}
    }
    const ok=await loadLists();
    loading=false;
    if(!ok)return;
    if(target&&pending===target)reconcile(target);
    void tagSections.tv.load();
    void tagSections.movies.load();
    void loadLookups();
    void loadExclusions();
    void loadLatestRuns();
  }
  // Pick up runs started elsewhere without holding the write lock or replacing a newer run.
  async function loadLatestRuns() {
    const snapshot=lists;
    for(const l of snapshot){
      const current=runs[l.id];
      const r=await listImportListRuns(l.id,1);
      if(!alive||snapshot!==lists)return;
      if(current!==runs[l.id])continue;
      const latest=r.ok?r.data?.items?.[0]:undefined;
      if(latest){runs[l.id]=latest;if(isRunActive(latest))void poll(l.id);}
    }
  }
  // Explicit readback after an unknown write outcome. A failed read keeps the lock and the draft;
  // a complete saved list decides, by stable identity, whether the pending write took effect.
  function reconcile(target:PendingWrite|BulkPending) {
    if(target.kind==='bulk_update'||target.kind==='bulk_delete'){
      const outcome=bulkReadback(target,lists);
      pending=null;write='idle';error='';selected=[];
      if(target.kind==='bulk_delete'&&outcome==='applied')for(const id of target.ids)forget(id);
      notice=describeBulkReadback(target,outcome);return;
    }
    const found=readback(target,lists);
    if(write==='conflict'&&found.kind==='not_applied'){error='The saved revision is still out of date. Reload import lists again.';return;}
    pending=null;write='idle';error='';testNote='';
    if(target.kind==='create'){
      if(found.kind==='unconfirmed')notice=`Import list "${found.item.name}" exists for ${DOMAIN_LABELS[found.item.media_type]}. We can’t confirm this draft created it. Your draft is kept. Choose Cancel to discard it and review the saved list.`;
      else if(found.kind==='possible_rename'){write='review';notice=`A new list may be "${target.name}" under another name. Copy any edits you need, then choose Cancel to review the saved lists before adding another.`;}
      else if(found.kind==='not_applied'&&found.item)notice=`The ${target.media?DOMAIN_LABELS[target.media]+' ':''}import list name "${target.name}" is already in use. Your draft is kept; choose another name before saving.`;
      else notice=`No saved ${target.media?DOMAIN_LABELS[target.media]+' ':''}import list is named "${target.name}". Your draft is kept; review it and save again.`;
    }else if(target.kind==='update'){
      if(found.kind==='not_applied'){editing=found.item;notice=`Saved import list "${target.name}" is unchanged. Your edits are kept; review them and save again.`;}
      else notice=found.kind==='missing'?`Import list "${target.name}" no longer exists.`:`Import list "${found.item?.name??target.name}" has a newer saved revision. We can’t confirm your changes were saved.`;
    }else if(found.kind==='applied'){forget(target.id);notice=`Import list "${target.name}" was deleted.`;}
    else notice=`Import list "${target.name}" still exists; it was not deleted.`;
  }
  // Drop per-list run state once a list is known to be gone.
  function forget(id:string) {
    pollTokens.set(id,(pollTokens.get(id)??0)+1);
    if(historyFor===id)historyFor=null;
    if(itemsFor?.id===id)itemsFor=null;
    if(authFor===id)closeAuth();
    delete runs[id];delete runErrors[id];
  }

  function choosePick(name:string) {
    pickImpl=name;
    const found=schema.find(s=>s.implementation===name);
    const domains=found?supportedDomains(found):[];
    if(found&&!domains.includes(pickMedia))pickMedia=domains[0]??'tv';
  }
  let tmdbApp=$state(''),tmdbRequest=$state(''),useGrant=$state(false);
  const canGrant=$derived(!editing && (impl?.implementation==='tmdb_tv_account'||impl?.implementation==='tmdb_movie_user'));
  const grantMode=$derived(canGrant && useGrant);
  const tmdbEnvReady=$derived(impl?.oauth_setup?.provider==='tmdb' && impl.oauth_setup.env_configured===true);
  const grantField=(name:string)=>name==='account_id'||name==='access_token';
  let tmdbAccount=$state(''),tmdbChoices=$state.raw<TmdbListChoice[]|null>(null);
  function resetGrant(){tmdbApp='';tmdbRequest='';useGrant=false;tmdbAccount='';tmdbChoices=null;peerChoices=null;}
  let peerChoices=$state.raw<PeerChoices|null>(null);
  async function loadPeerFilters(){
    if(!draft||!impl||writeLocked||draftBlocked)return;
    peerChoices=null;
    // Local defaults for automatic adds aren't needed to query the remote instance.
    const input=buildInput({...draft,enableAutomaticAdd:false},impl,editing?.secrets_configured??[]);
    if(!input.ok){error=input.error;return;}
    testing=true;error='';
    const result=await loadPeerChoices({draft:input.data,...(editing?{existing_id:editing.id}:{})});
    if(!alive)return;
    testing=false;
    if(!result.ok){error=result.error;return;}
    peerChoices=result.data;
  }
  async function loadAccountLists(){
    const access=draft?.secrets.access_token?.trim();
    if(writeLocked||draftBlocked||!tmdbAccount.trim()||!access)return;
    testing=true;error='';tmdbChoices=null;
    const result=await loadTmdbLists(tmdbAccount.trim(),access);
    if(!alive)return;
    testing=false;
    if(!result.ok){error=result.error;return;}
    if(!Array.isArray(result.data)){error='Invalid TMDb list response.';return;}
    tmdbChoices=result.data;
  }
  async function startGrant(){
    const token=tmdbApp.trim();
    if(writeLocked||draftBlocked||!grantMode||(!token&&!tmdbEnvReady))return;
    testing=true;error='';tmdbRequest='';
    const result=await startTmdbGrant(token||undefined);
    if(!alive)return;
    testing=false;
    if(!result.ok){error=result.error;return;}
    if(typeof result.data!=='string'||!result.data||result.data.length>1024){error='Invalid TMDb approval response.';return;}
    tmdbRequest=result.data;
  }
  function startAdd() {
    const found=pickable;
    if(!found||writeLocked||!lookupsReady||!supportedDomains(found).includes(pickMedia))return;
    resetGrant();editing=null;draft=blankDraft(found,pickMedia);notice='';error='';testNote='';
  }
  function startEdit(l:ImportList) {
    const found=schema.find(s=>s.implementation===l.implementation);
    if(!found||writeLocked||!lookupsReady)return;
    resetGrant();editing=l;draft=draftFromList(l,found);notice='';error='';testNote='';
  }
  function cancel() {if(writeLocked)return;write='idle';resetGrant();draft=null;editing=null;notice='';error='';testNote='';}
  function built() {
    if(!draft||!impl)return null;
    const fields=grantMode?impl.fields.filter(f=>!grantField(f.name)):impl.fields;
    const input=buildInput(draft,{...impl,fields},editing?.secrets_configured??[]);
    if(!input.ok){error=input.error;return null;}
    return input.data;
  }
  async function save() {
    if(!draft||writeLocked||draftBlocked)return;
    const input=built();
    if(!input)return;
    if(grantMode&&!tmdbRequest){error='Request approval from TMDb before saving.';return;}
    const target:PendingWrite=editing?{kind:'update',id:editing.id,name:editing.name,revision:editing.revision}:{kind:'create',name:input.name,media:input.media_type,existingIds:lists.map(l=>l.id)};
    write='busy';error='';notice='';
    const result=editing?await updateImportList(editing.id,input):
      grantMode?await createTmdbList(tmdbApp.trim()||undefined,tmdbRequest,input):await createImportList(input);
    // Approval is single use. Reconcile uncertain writes before starting another.
    tmdbRequest='';
    if(!alive)return;
    if(!result.ok){
      if(target.kind==='update'&&result.code==='import_list_revision_conflict'){
        pending=target;write='conflict';await load(target);return;
      }
      if(uncertainFailure(result)){pending=target;write='uncertain';}else write='idle';
      error=result.error;return;
    }
    notice=`Import list "${result.data.name}" saved.`;
    // Typed secrets leave state with the draft.
    resetGrant();draft=null;editing=null;testNote='';await loadLists();write='idle';
  }
  async function runTest() {
    if(!draft||writeLocked||draftBlocked)return;
    const input=built();
    if(!input)return;
    testing=true;error='';testNote='';
    const result=await testImportListDraft({draft:input,...(editing?{existing_id:editing.id}:{})});
    if(!alive)return;
    testing=false;
    if(!result.ok){error=result.error;return;}
    testNote=describeTest(result.data);
  }
  async function testAll() {
    if(writeLocked)return;
    testing=true;error='';notice='';
    const enabled=lists.filter(item=>item.enabled);
    const reports=[];
    for(const list of enabled){
      notice=`Testing ${reports.length+1} of ${enabled.length} · ${list.name}`;
      const result=await testSavedImportList(list.id);
      if(!alive)return;
      reports.push(`${list.name}: ${result.ok?describeTest(result.data):result.error}`);
    }
    testing=false;notice=reports.join(' · ');
  }
  async function testSaved(l:ImportList) {
    if(writeLocked)return;
    testing=true;error='';notice='';
    const result=await testSavedImportList(l.id);
    if(!alive)return;
    testing=false;
    if(!result.ok){error=result.error;return;}
    notice=`${l.name}: ${describeTest(result.data)}`;
  }
  async function remove(l:ImportList) {
    if(writeLocked||!await confirmAction(`Delete import list "${l.name}"? Its sync history is discarded; series and movies it added stay in the library.`))return;
    write='busy';error='';notice='';
    const result=await deleteImportList(l.id);
    if(!alive)return;
    if(!result.ok){
      if(uncertainFailure(result)){pending={kind:'delete',id:l.id,name:l.name};write='uncertain';}else write='idle';
      error=result.error;return;
    }
    forget(l.id);
    notice=`Import list "${l.name}" deleted.`;await loadLists();write='idle';
  }

  // Sync runs: sequential polling that stops on a terminal run, when hidden, or on unmount.
  async function poll(id:string) {
    const token=(pollTokens.get(id)??0)+1;
    pollTokens.set(id,token);paused.delete(id);
    for(let attempt=0;attempt<MAX_POLLS;attempt++){
      await sleep(pollDelay(attempt));
      if(!alive||pollTokens.get(id)!==token)return;
      if(document.hidden){paused.add(id);return;}
      const r=await listImportListRuns(id,RUN_HISTORY);
      if(!alive||pollTokens.get(id)!==token)return;
      if(!r.ok){runErrors[id]=`Run status could not be read: ${r.error}`;return;}
      delete runErrors[id];
      const current=runs[id];
      const fresh=r.data.items.find(x=>x.id===current?.id)??(current?undefined:r.data.items[0]);
      if(!fresh)return;
      runs[id]=fresh;
      if(!isRunActive(fresh)){await finishRun(id);return;}
    }
    runErrors[id]='Stopped watching this run. Reload to check it again.';
  }
  // A terminal run can arrive after a write's list request started. Coalesce those refreshes
  // until the foreground read settles; an explicit read started later already includes the run.
  $effect(()=>{if(refreshPending&&!writeLocked)void loadLists();});
  async function finishRun(id:string) {
    if(writeLocked)refreshPending=true;else await loadLists();
    if(!alive)return;
    if(historyFor===id)await loadHistory(id);
    if(itemsFor?.id===id){itemsFor=lists.find(l=>l.id===id)??itemsFor;await loadItems();}
  }
  function onVisibility() {
    if(document.hidden)return;
    for(const id of [...paused])void poll(id);
    if(authPaused&&authFor){authPaused=false;void pollAuth(authFor);}
  }

  // Device authorization: the server paces polls; this loop only waits for the time it reports.
  function setAuth(a:ImportListAuthorization) {auth=a;authAt=Date.now();authTick=authAt;}
  function closeAuth() {authToken++;authFor=null;auth=null;authError='';authNotice='';authAnswer='';authPaused=false;}
  async function toggleAuth(l:ImportList) {
    if(authFor===l.id){closeAuth();return;}
    closeAuth();authFor=l.id;
    // The read belongs to this opening: closing, reopening or any later authorization action
    // advances authToken, and a stale answer must not overwrite what those showed.
    const token=authToken;
    const r=await getImportListAuthorization(l.id);
    if(!alive||authFor!==l.id||authToken!==token)return;
    if(!r.ok){authError=r.error;return;}
    setAuth(r.data);
    if(sessionActive(r.data))void pollAuth(l.id);
  }
  // The progress region already states denial, expiry and failure; approval also gets a notice.
  async function settled(id:string,a:ImportListAuthorization) {
    authNotice='';
    if(a.state!=='connected'||a.session?.status!=='approved')return;
    await loadLists();
    if(alive&&authFor===id)authNotice=`Connected with ${authLabel(id)}. Syncs now use this authorization.`;
  }
  async function pollAuth(id:string) {
    const token=++authToken;
    authPaused=false;
    for(let i=0;i<MAX_AUTH_POLLS;i++){
      if(!auth||!sessionActive(auth))return;
      await sleep(authorizationPollDelay(auth));
      if(!alive||authToken!==token||authFor!==id)return;
      if(document.hidden){authPaused=true;return;}
      const r=await pollImportListAuthorization(id);
      if(!alive||authToken!==token||authFor!==id)return;
      if(!r.ok){authError=`Authorization status could not be checked: ${r.error}`;return;}
      setAuth(r.data);
      if(!sessionActive(r.data)){await settled(id,r.data);return;}
    }
    authError='Stopped checking this authorization. Use "Check approval now" to continue.';
  }
  // A lost answer or 5xx may follow a committed change: show what the server now holds, keeping the error.
  async function rereadAuth(id:string) {
    const token=authToken;
    const r=await getImportListAuthorization(id);
    if(!alive||authFor!==id||authToken!==token||!r.ok)return;
    setAuth(r.data);
    authError+=' The status below was read again after this failure.';
    if(sessionActive(r.data))void pollAuth(id);
  }
  async function startAuth(l:ImportList) {
    if(authBusy)return;
    authBusy=true;authError='';authNotice='';authToken++;
    const r=await startImportListAuthorization(l.id);
    authBusy=false;
    if(!alive||authFor!==l.id)return;
    if(!r.ok){authError=r.error;if(uncertainFailure(r))await rereadAuth(l.id);return;}
    setAuth(r.data);
    void pollAuth(l.id);
  }
  async function checkAuth(id:string) {
    if(authBusy)return;
    authBusy=true;authError='';
    const r=await pollImportListAuthorization(id);
    authBusy=false;
    if(!alive||authFor!==id)return;
    if(!r.ok){authError=r.error;return;}
    setAuth(r.data);
    if(sessionActive(r.data)){authNotice='Not approved yet; checking continues.';void pollAuth(id);}
    else await settled(id,r.data);
  }
  async function cancelAuth(id:string) {
    if(authBusy)return;
    authBusy=true;authError='';authToken++;
    const r=await cancelImportListAuthorization(id);
    authBusy=false;
    if(!alive||authFor!==id)return;
    if(!r.ok){authError=r.error;if(uncertainFailure(r))await rereadAuth(id);return;}
    setAuth(r.data);authNotice='Authorization cancelled. The existing connection, if any, is unchanged.';
  }
  async function disconnectAuth(l:ImportList) {
    const label=grantLabel(l.implementation);
    if(authBusy||!await confirmAction(`Disconnect "${l.name}" from ${label}? Its stored tokens are forgotten here (revoke the app on ${label} to end the grant there). Items and library additions stay.`))return;
    authBusy=true;authError='';authToken++;
    const r=await disconnectImportListAuthorization(l.id);
    authBusy=false;
    if(!alive||authFor!==l.id)return;
    if(!r.ok){authError=r.error;if(uncertainFailure(r))await rereadAuth(l.id);return;}
    setAuth(r.data);authNotice='Disconnected. Syncs use a saved static token or public list, if any.';
    await loadLists();
  }
  async function completeAuth(id:string|null,text:string) {
    const answer=redirectAnswer(text);
    if(!answer){authError='Paste the full address MyAnimeList sent you to; it must contain its code and state.';return;}
    if(authBusy)return;
    authBusy=true;authError='';authNotice='';authToken++;
    const r=await completeImportListAuthorization(answer.state,answer.code);
    authBusy=false;
    if(!alive)return;
    // A lost or failed answer may hide a completed grant: an open section reads its status again;
    // the single-use answer is never sent again.
    if(!r.ok){
      if(id!==null&&completionInSection(authFor,id)){authError=r.error;if(uncertainFailure(r))await rereadAuth(id);}
      else error=r.error;
      return;
    }
    authAnswer='';
    // The answer's state names its list, which need not be the section it was submitted from.
    const done=r.data.list_id;
    if(completionInSection(authFor,done)){setAuth(r.data);await settled(done,r.data);if(!authNotice)authNotice=describeSession(r.data,authLabel(done));return;}
    await loadLists();
    notice=r.data.state==='connected'&&r.data.session?.status==='approved'
      ?'Connected with MyAnimeList. Syncs now use this authorization.'
      :`MyAnimeList authorization not completed: ${describeSession(r.data,'MyAnimeList')}`;
  }
  /** A MyAnimeList redirect that landed on this app: complete it once, then drop it from the address. */
  async function completeFromAddress() {
    if(!redirectAnswer(location.search))return;
    const text=location.search;
    window.history.replaceState(window.history.state,'',location.pathname+location.hash);
    await completeAuth(null,text);
  }
  const suggestedRedirect=appAddress;
  async function copyCode(code:string) {
    try{await navigator.clipboard.writeText(code);authNotice='Code copied.';}
    catch{authNotice='Copying is not available here; select the code and copy it instead.';}
  }
  async function syncNow(l:ImportList) {
    if(writeLocked)return;
    error='';notice='';delete runErrors[l.id];
    const r=await syncImportList(l.id);
    if(!alive)return;
    if(!r.ok){error=r.error;return;}
    runs[l.id]=r.data;
    if(isRunActive(r.data))void poll(l.id);else await finishRun(l.id);
  }
  async function resumeRun(l:ImportList,run:ImportListRun) {
    if(writeLocked)return;
    error='';notice='';delete runErrors[l.id];
    const r=await resumeImportListRun(l.id,run.id);
    if(!alive)return;
    if(!r.ok){error=r.error;return;}
    runs[l.id]=r.data;
    if(isRunActive(r.data))void poll(l.id);else await finishRun(l.id);
  }
  async function syncAll() {
    if(writeLocked)return;
    error='';notice='';
    const r=await syncAllImportLists();
    if(!alive)return;
    if(!r.ok){error=r.error;return;}
    for(const run of r.data.runs){runs[run.list_id]=run;if(isRunActive(run))void poll(run.list_id);}
    notice=`Sync requested for ${r.data.runs.length} list${r.data.runs.length===1?'':'s'}; ${r.data.skipped} skipped (disabled or already syncing).`;
  }

  async function loadHistory(id:string) {
    const r=await listImportListRuns(id,RUN_HISTORY);
    if(!alive||historyFor!==id)return;
    historyError=r.ok?'':r.error;
    if(r.ok)history=r.data.items;
  }
  async function toggleHistory(l:ImportList) {
    if(historyFor===l.id){historyFor=null;return;}
    historyFor=l.id;history=[];historyError='';
    await loadHistory(l.id);
  }
  async function loadItems() {
    const list=itemsFor;
    if(!list)return;
    const version=++itemVersion;
    itemsLoading=true;itemsError='';
    const r=await listImportListItems(list.id,{...(itemState?{state:itemState}:{}),limit:PAGE,offset:itemPage*PAGE});
    if(!alive||version!==itemVersion)return;
    itemsLoading=false;
    if(!r.ok){itemsError=r.error;return;}
    itemRows=r.data.items;itemTotal=r.data.total;
  }
  function openItems(l:ImportList) {
    if(itemsFor?.id===l.id){itemsFor=null;return;}
    itemsFor=l;itemState='';itemPage=0;itemRows=[];itemTotal=0;void loadItems();
  }
  function itemIds(i:ImportListItem) {
    return [i.tvdb_id!==null?`TVDB ${i.tvdb_id}`:'',i.tmdb_id!==null?`TMDb ${i.tmdb_id}`:'',i.imdb_id??''].filter(Boolean).join(', ');
  }

  async function loadExclusions(canClamp=true):Promise<void> {
    const version=++exVersion;
    exLoading=true;exLoaded=false;exError='';
    const r=await listImportListExclusions({...(exFilter?{media_type:exFilter}:{}),limit:PAGE,offset:exPage*PAGE});
    if(!alive||version!==exVersion)return;
    exLoading=false;
    if(!r.ok){exError=r.error;return;}
    if(!Array.isArray(r.data?.items)||!Number.isSafeInteger(r.data.total)||r.data.total<0||r.data.offset!==exPage*PAGE){
      exError='Exclusions could not be read: invalid API response.';return;
    }
    if(r.data.items.length===0&&r.data.total>0){
      const last=pageCount(r.data.total,PAGE)-1;
      if(canClamp&&exPage>last){exPage=last;return loadExclusions(false);}
      exError='Exclusions could not be read: inconsistent page.';return;
    }
    exRows=r.data.items;exTotal=r.data.total;exLoaded=true;
    const visible=new Set(exRows.map(e=>e.id));
    exSelected=exSelected.filter(id=>visible.has(id));
  }
  function setFilter(value:string) {exFilter=value==='tv'||value==='movies'?value:'';gotoExPage(0);}
  function gotoExPage(p:number) {exPage=p;exSelected=[];exRows=[];void loadExclusions();}
  async function addExclusion() {
    if(exBusy)return;
    const input=buildExclusion(exAdd.media,exAdd.id,exAdd.title,exAdd.year);
    if(!input.ok){exError=input.error;return;}
    exBusy=true;exError='';exNotice='';
    const r=await addImportListExclusion(input.data);
    if(!alive)return;
    exBusy=false;
    if(!r.ok){exError=r.error;return;}
    exNotice=`Excluded "${r.data.title}" (${DOMAIN_LABELS[r.data.media_type]} ${r.data.external_id}).`;
    exAdd={...exAdd,id:'',title:'',year:''};
    await loadExclusions();
  }
  async function removeExclusion(e:ImportListExclusion) {
    if(exBusy||!await confirmAction(`Remove the exclusion for "${e.title}"? Lists may add it again on their next sync.`))return;
    exBusy=true;exError='';exNotice='';
    const r=await deleteImportListExclusion(e.id);
    if(!alive)return;
    exBusy=false;
    if(!r.ok){exError=r.error;return;}
    exNotice=`Exclusion for "${e.title}" removed.`;
    await loadExclusions();
  }
  async function removeSelected() {
    const ids=[...exSelected];
    if(exBusy||ids.length===0||!await confirmAction(`Remove ${ids.length} exclusion${ids.length===1?'':'s'}? Lists may add these titles again on their next sync.`))return;
    exBusy=true;exError='';exNotice='';
    const r=await bulkDeleteImportListExclusions(ids);
    if(!alive)return;
    exBusy=false;
    if(!r.ok){exError=r.error;return;}
    exNotice=`${ids.length} exclusion${ids.length===1?'':'s'} removed.`;exSelected=[];
    await loadExclusions();
  }
  const toggleId=(list:number[],id:number)=>list.includes(id)?list.filter(t=>t!==id):[...list,id];
  const allSelected=$derived(exRows.length>0&&exRows.every(e=>exSelected.includes(e.id)));

  onMount(()=>{
    void load();
    void completeFromAddress();
    document.addEventListener('visibilitychange',onVisibility);
    return()=>{alive=false;document.removeEventListener('visibilitychange',onVisibility);};
  });
</script>
<section aria-label={tr("Import lists")} aria-busy={loading||inFlight}>
  <h2>{tr("Import lists")}</h2>
  <p>{tr("Import lists add series and movies from external sources on a schedule. Credentials are write-only: they are stored encrypted and never shown again. A list with automatic add turned off records what it finds without adding anything.")}</p>
  {#if loading}<p role="status">{tr("Loading import lists…")}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if lookupError}<p role="alert">{lookupError}</p>{/if}
  {#if notice}<p role="status" aria-label={tr("Notice")}>{tr(notice)}</p>{/if}
  {#if staleEdit}<p role="alert">{tr("This draft is out of date. Copy any edits you want to keep, then choose Cancel to return to the saved import lists.")}</p>{/if}
  {#if pending}
    <div role="alert">
      <p>{write==='conflict'?tr('The import list changed elsewhere. Reload to get the current revision.'):tr('Write outcome unknown. Reload before another write.')}{draft?' Your draft is kept.':''}</p>
      <button type="button" disabled={loading||inFlight} onclick={()=>void load(pending)}>{tr("Reload import lists")}</button>
    </div>
  {/if}
  {#if !draft}
    <div class="toolbar">
      <button type="button" disabled={writeLocked||!lists.some(list=>list.enabled)} onclick={testAll}>{tr('Test all enabled lists')}</button>
      <button type="button" disabled={writeLocked||lists.length===0} onclick={syncAll}>{tr("Sync all")}</button>
      <button type="button" disabled={writeLocked||selectedLists.length===0||bulkOpen} onclick={()=>{bulkOpen=true;}}>{tr("Edit selected (")}{selectedLists.length})</button>
    </div>
    {#if bulkOpen&&selectedLists.length}
      <ImportListsBulk lists={selectedLists}
        profiles={bulkDomain?lookups.profiles[bulkDomain].map(p=>({id:p.id,name:p.name})):[]}
        roots={bulkDomain?lookups.roots[bulkDomain].map(r=>({id:r.id,path:r.path})):[]}
        tags={bulkDomain?tagSections[bulkDomain].items.map(t=>({id:t.id,label:t.label})):[]}
        minimumFor={listMinimum}
        onapplied={updated=>bulkFinished(`Updated ${updated.length} import ${updated.length===1?'list':'lists'}.`)}
        ondeleted={ids=>bulkFinished(`Deleted ${ids.length} import ${ids.length===1?'list':'lists'}. Series and movies they added stay in the library.`)}
        oncancel={()=>{bulkOpen=false;}}
        onbusy={b=>{bulkBusy=b;}}
        onuncertain={(target,message)=>{pending=target;write='uncertain';bulkOpen=false;error=message;}} />
    {/if}
    <ul class="list-items" aria-label={tr("Configured import lists")}>
      {#each lists as l (l.id)}
        {@const run=runs[l.id]}
        <li>
          <div class="head">
            <input type="checkbox" aria-label={tr('Select {0}', { 0: l.name })} disabled={writeLocked} checked={selected.includes(l.id)} onchange={e=>toggleSelected(l.id,e.currentTarget.checked)}/>
            <strong>{l.name}</strong>
            <span class="badge">{implLabel(l.implementation)}</span>
            <span class="badge" aria-label={tr('Media type {0}', { 0: DOMAIN_LABELS[l.media_type] })}>{DOMAIN_LABELS[l.media_type]}</span>
            <span class="badge">{l.enabled?tr('Enabled'):tr('Disabled')}</span>
            <span class="badge">{l.enable_automatic_add?tr('Automatic add'):tr('Record only')}</span>
          </div>
          <p class="meta">Every {l.interval_minutes} {tr("min")}{l.tag_ids.length?`, ${l.tag_ids.length} tag${l.tag_ids.length===1?'':'s'}`:''}. {listStatus(l)}.</p>
          {#if run}<p role="status" aria-label={tr('Sync status {0}', { 0: l.name })}>{describeRun(run,true,!l.enable_automatic_add)}</p>{/if}
          {#if runErrors[l.id]}<p role="alert">{runErrors[l.id]}</p>{/if}
          <div class="actions">
            <button type="button" disabled={writeLocked||isRunActive(run)} onclick={()=>syncNow(l)} aria-label={tr('Sync now {0}', { 0: l.name })}>{tr("Sync now")}</button>
            {#if run&&isRunResumable(run)}<button type="button" disabled={writeLocked} onclick={()=>resumeRun(l,run)} aria-label={tr('Resume interrupted sync {0}', { 0: l.name })}>{tr("Resume")}</button>{/if}
            <button type="button" disabled={writeLocked||!lookupsReady} onclick={()=>startEdit(l)} aria-label={tr('Edit {0}', { 0: l.name })}>{tr("Edit")}</button>
            <button type="button" disabled={writeLocked} onclick={()=>testSaved(l)} aria-label={tr('Test {0}', { 0: l.name })}>{tr("Test")}</button>
            <button type="button" aria-expanded={historyFor===l.id} onclick={()=>toggleHistory(l)} aria-label={tr('Recent syncs {0}', { 0: l.name })}>{tr("Recent syncs")}</button>
            <button type="button" aria-expanded={itemsFor?.id===l.id} onclick={()=>openItems(l)} aria-label={tr('Items {0}', { 0: l.name })}>{tr("Items")}</button>
            <button type="button" aria-label={tr('Cleanup {0}', { 0: l.name })} aria-expanded={cleanupFor===l.id} onclick={()=>cleanupFor=cleanupFor===l.id?null:l.id}>{tr("Cleanup")}</button>
            {#if authSupported(l)}<button type="button" aria-expanded={authFor===l.id} onclick={()=>toggleAuth(l)} aria-label={tr('Authorization {0}', { 0: l.name })}>{tr("Authorization")}</button>{/if}
            <button type="button" disabled={writeLocked} onclick={()=>remove(l)} aria-label={tr('Delete {0}', { 0: l.name })}>{tr("Delete")}</button>
          </div>
          {#if cleanupFor===l.id}
            {#key l.revision}
              <ListCleanup list={l} tags={tagSections.tv.items} locked={writeLocked||isRunActive(run)} />
            {/key}
          {/if}
          {#if authFor===l.id}
            <div role="group" aria-label={tr('Authorization for {0}', { 0: l.name })} class="sub" aria-busy={authBusy}>
              {#if authError}<p role="alert" aria-label={tr("Authorization error")}>{authError}</p>{/if}
              {#if !auth&&!authError}<p role="status">{tr("Loading authorization…")}</p>{/if}
              {#if auth}
                <p role="status" aria-label={tr('Authorization status {0}', { 0: l.name })}>{describeAuthorization(auth,authLabel(l.id))}</p>
                {#if auth.state==='reconnect_required'}<p role="alert" aria-label={tr('Reconnect required {0}', { 0: l.name })}>{tr("Syncs of this list fail until it is connected again.")}</p>{/if}
                {#if auth.session&&sessionActive(auth)}
                  <div class="device">
                    {#if auth.method==='redirect'}
                      <p>{#if linkable(auth.session.verification_url)}<a href={auth.session.verification_url} target="_blank" rel="noopener noreferrer">{tr("Approve access on MyAnimeList (opens a new tab)")}</a>{/if}{tr(". MyAnimeList then sends you to the redirect URL saved on this list. If that is this app, opening Import lists there completes the authorization; otherwise paste the full address you were sent to:")}</p>
                      <form class="code-row" onsubmit={e=>{e.preventDefault();void completeAuth(l.id,authAnswer);}}>
                        <label>{tr("Address after approval")}<input type="url" autocomplete="off" spellcheck="false" maxlength="4096" bind:value={authAnswer} aria-describedby={`auth-expiry-${l.id}`}/></label>
                        <button type="submit" disabled={authBusy||!authAnswer.trim()}>{tr("Complete authorization")}</button>
                      </form>
                      <p id={`auth-expiry-${l.id}`}>This authorization can be completed for <span class="countdown">{formatCountdown(authRemaining)}</span>{tr(", once.")}</p>
                    {:else if auth.method==='pin'}
                      <p>{#if linkable(auth.session.verification_url)}<a href={auth.session.verification_url} target="_blank" rel="noopener noreferrer">{tr("Sign in with plex.tv (opens a new tab)")}</a>{/if} {tr("and approve this device. The page shows PIN")} <code class="user-code" aria-label="Plex PIN">{auth.session.user_code}</code>.</p>
                      <p>{tr("The PIN expires in")} <span class="countdown">{formatCountdown(authRemaining)}</span>{tr(". Approval is checked every")} {auth.session.interval_seconds} s.</p>
                    {:else}
                      <p>{tr("Open")} {#if linkable(auth.session.verification_url)}<a href={auth.session.verification_url} target="_blank" rel="noopener noreferrer">{auth.session.verification_url}</a>{:else}{auth.session.verification_url}{/if} {tr("on any device, sign in to")} {authLabel(l.id)} {tr("and enter this code:")}</p>
                      <p class="code-row"><code class="user-code" aria-label={tr('{0} user code', { 0: authLabel(l.id) })}>{auth.session.user_code}</code>
                        <button type="button" onclick={()=>copyCode(auth!.session!.user_code)}>{tr("Copy code")}</button></p>
                      <p>{tr("The code expires in")} <span class="countdown">{formatCountdown(authRemaining)}</span>{tr(". Approval is checked every")} {auth.session.interval_seconds} s.</p>
                    {/if}
                  </div>
                {/if}
                {#if auth.session&&describeSession(auth,authLabel(l.id))}<p role="status" aria-label={tr('Authorization progress {0}', { 0: l.name })}>{describeSession(auth,authLabel(l.id))}</p>{/if}
                <div class="actions">
                  {#if sessionActive(auth)}
                    {#if auth.method!=='redirect'}<button type="button" disabled={authBusy} onclick={()=>checkAuth(l.id)}>{tr("Check approval now")}</button>{/if}
                    <button type="button" disabled={authBusy} onclick={()=>cancelAuth(l.id)}>{tr("Cancel authorization")}</button>
                  {:else}
                    <button type="button" disabled={authBusy} onclick={()=>startAuth(l)}>{auth.state==='none'?`Connect with ${authLabel(l.id)}`:`Reconnect with ${authLabel(l.id)}`}</button>
                  {/if}
                  {#if auth.state!=='none'}<button type="button" disabled={authBusy} onclick={()=>disconnectAuth(l)}>{tr("Disconnect")}</button>{/if}
                </div>
                {#if authNotice}<p role="status" aria-label={tr("Authorization notice")}>{authNotice}</p>{/if}
              {/if}
            </div>
          {/if}
          {#if historyFor===l.id}
            {@const snapshot=history.find(h=>h.fetched)}
            <div role="group" aria-label={tr('Recent syncs for {0}', { 0: l.name })} class="sub">
              {#if historyError}<p role="alert">{historyError}</p>{/if}
              <ul>{#each history as h (h.id)}<li>{formatTime(h.created_at)} ({h.origin}): {describeRun(h,h===snapshot,!l.enable_automatic_add)}</li>{:else}<li>{tr("No syncs yet.")}</li>{/each}</ul>
            </div>
          {/if}
          {#if itemsFor?.id===l.id}
            <div role="group" aria-label={tr('Items for {0}', { 0: l.name })} class="sub">
              <label>{tr("Show")}
                <select aria-label={tr("Item state")} bind:value={itemState} onchange={()=>{itemPage=0;void loadItems();}}>
                  <option value="">All items</option>
                  {#each IMPORT_LIST_ITEM_STATES as s (s)}<option value={s}>{ITEM_STATE_LABELS[s]}</option>{/each}
                </select>
              </label>
              {#if itemsLoading}<p role="status">{tr("Loading items…")}</p>{/if}
              {#if itemsError}<p role="alert">{itemsError}</p>{/if}
              <button type="button" disabled={itemsLoading} onclick={()=>void loadItems()}>Refresh items</button>
              <ul aria-label={tr("List items")}>
                {#each itemRows as i (i.key)}
                  <li>{i.title}{i.year?` (${i.year})`:''} <span class="badge">{ITEM_STATE_LABELS[i.state]??i.state}</span> <small>{itemIds(i)}</small>{#if i.error_code} <small>{describeError(i.error_code)}</small>{/if}{#if i.search_status} <small>{describeSearch(i.search_status,i.search_error_code,i)}</small>{/if}</li>
                {:else}{#if !itemsLoading}<li>{tr("No items")}{itemState?` in this state`:' recorded yet; sync the list to fetch them'}.</li>{/if}{/each}
              </ul>
              <div class="actions">
                <button type="button" disabled={itemPage===0||itemsLoading} onclick={()=>{itemPage--;void loadItems();}}>{tr("Previous items")}</button>
                <span>{tr("Page")} {itemPage+1} of {pageCount(itemTotal,PAGE)} ({itemTotal} {tr("item")}{itemTotal===1?'':'s'})</span>
                <button type="button" disabled={itemPage+1>=pageCount(itemTotal,PAGE)||itemsLoading} onclick={()=>{itemPage++;void loadItems();}}>Next items</button>
              </div>
            </div>
          {/if}
        </li>
      {:else}
        {#if !loading}<li>{tr("No import lists are configured.")}</li>{/if}
      {/each}
    </ul>
    <form class="add" onsubmit={e=>{e.preventDefault();startAdd();}} aria-label={tr("Add import list")}>
      <label>{tr("Implementation")}
        <select aria-label={tr("Implementation")} disabled={writeLocked} value={pickImpl} onchange={e=>choosePick(e.currentTarget.value)}>
          {#each schema.filter(s=>!s.discontinued) as s (s.implementation)}<option value={s.implementation}>{s.label}</option>{/each}
        </select>
      </label>
      <label>{tr("Media type")}
        <select aria-label={tr("List media type")} disabled={writeLocked} bind:value={pickMedia}>
          {#each pickable?supportedDomains(pickable):[] as d (d)}<option value={d}>{DOMAIN_LABELS[d]}</option>{/each}
        </select>
      </label>
      <button type="submit" disabled={writeLocked||!lookupsReady||!pickable}>{tr("Add list")}</button>
    </form>
  {:else if impl}
    {@const tagSection=tagSections[draft.media]}
    {@const missing=tagSection.missingIds(draft.tagIds)}
    <form onsubmit={e=>{e.preventDefault();void save();}} aria-label={editing?`Edit ${editing.name}`:`Add ${impl.label}`}>
      <fieldset disabled={writeLocked}>
        <legend>{editing?tr('Edit'):tr('Add')} {impl.label} ({DOMAIN_LABELS[draft.media]})</legend>
        <p>{impl.description}</p>
        {#if impl.implementation.startsWith('tmdb_tv_')}
          <p>{tr("Sync checks each series against its TMDb external IDs. Series without a TVDB match remain unresolved.")}</p>
        {/if}
        <label>{tr("Name")}<input bind:value={draft.name} autocomplete="off" required/></label>
        <label class="inline"><input type="checkbox" bind:checked={draft.enabled}/> {tr("Enabled")}</label>
        {#if !editing&&supportedDomains(impl).length>1}
          <label>{tr("Media type")}
            <select aria-label={tr("Media type")} value={draft.media} onchange={e=>{if(draft)draft=withDomain(draft,e.currentTarget.value==='movies'?'movies':'tv',impl??undefined);}}>
              {#each supportedDomains(impl) as d (d)}<option value={d}>{DOMAIN_LABELS[d]}</option>{/each}
            </select>
          </label>
        {/if}
        {#if canGrant}
          <label class="inline"><input type="checkbox" checked={useGrant} onchange={e=>{resetGrant();useGrant=e.currentTarget.checked;}}/> {tr("Authorize a new TMDb account")}</label>
          {#if grantMode}
            <label>{tr("TMDb application read token")}
              <input type="password" autocomplete="new-password" maxlength="1024" placeholder={tmdbEnvReady?tr('Optional (using HRRDARR_TMDB_ACCESS_TOKEN)'):''} bind:value={tmdbApp} oninput={()=>tmdbRequest=''}/>
            </label>
            <button type="button" disabled={draftBlocked||(!tmdbApp.trim()&&!tmdbEnvReady)} onclick={startGrant}>{tr("Request TMDb approval")}</button>
            {#if tmdbRequest}
              <a target="_blank" rel="noopener noreferrer" href={`https://www.themoviedb.org/auth/access?request_token=${encodeURIComponent(tmdbRequest)}`}>{tr("Approve on TMDb (opens a new tab)")}</a>
              <p role="status">{tr("Approve the request, then return here and save this list. Test the saved list to check access.")}</p>
            {/if}
          {/if}
        {/if}
        {#if legacyAiringNote(draft,impl)}<p class="meta" role="note">{legacyAiringNote(draft,impl)}</p>{/if}
        {#each impl.fields.filter(f=>!grantMode||!grantField(f.name)).filter(f=>fieldApplies(impl!,draft!.settings,draft!.media,f.name)) as f (f.name)}
          {#if f.secret}
            <label>{f.label}{f.required?' *':''}
              <input type="password" autocomplete="new-password" placeholder={editing?.secrets_configured.includes(f.name)?tr('Configured (leave blank to keep)'):''} bind:value={draft.secrets[f.name]} oninput={()=>{tmdbChoices=null;peerChoices=null;}}/>
            </label>
            {#if editing?.secrets_configured.includes(f.name)&&!f.required}<label class="inline"><input type="checkbox" checked={draft.cleared.includes(f.name)} onchange={()=>draft!.cleared=draft!.cleared.includes(f.name)?draft!.cleared.filter(c=>c!==f.name):[...draft!.cleared,f.name]}/> {tr("Clear")} {f.label}</label>{/if}
          {:else if f.kind==='boolean'}
            <label class="inline"><input type="checkbox" checked={draft.settings[f.name]===true} onchange={e=>draft!.settings[f.name]=e.currentTarget.checked}/> {f.label}</label>
          {:else if f.kind==='select'||f.options.length>0}
            <label>{f.label}<select aria-label={f.label} value={String(draft.settings[f.name]??"")} onchange={e=>{
                if(!draft||!impl)return;
                const value=e.currentTarget.value;
                if(value==='')delete draft.settings[f.name];else draft.settings[f.name]=f.kind==='number'?Number(value):value;
                const minimum=minimumInterval(impl,draft.settings,draft.media);
                if(Number(draft.intervalMinutes)<minimum)draft.intervalMinutes=minimum;
              }}>{#if draft.settings[f.name]===undefined||!f.required}<option value="" disabled={f.required}>{f.required?tr('Choose…'):tr('Not set')}</option>{/if}{#each fieldOptions(impl,f,draft.media,draft.settings[f.name]) as o (o)}<option value={o}>{f.option_labels?.[o]??o}</option>{/each}</select></label>
          {:else if impl.implementation==='tmdb_tv_list'&&f.name==='account_list_id'}
            <label>{tr("TMDb v4 account ID")}
              <input autocomplete="off" maxlength="128" bind:value={tmdbAccount} oninput={()=>tmdbChoices=null}/>
            </label>
            <button type="button" disabled={draftBlocked||!tmdbAccount.trim()||!draft.secrets.access_token?.trim()} onclick={loadAccountLists}>{tr("Load account lists")}</button>
            {#if tmdbChoices?.length===0}<p role="status">{tr("No lists found for this account.")}</p>{/if}
            <label>{tr("Account list")}
              <select value={String(draft.settings.account_list_id??'')} onchange={e=>{
                if(!draft)return;
                const value=e.currentTarget.value;
                if(!value)delete draft.settings.account_list_id;
                else {draft.settings.account_list_id=Number(value);delete draft.settings.list_id;}
              }}>
                <option value="">{tr("Use manual list ID")}</option>
                {#if draft.settings.account_list_id&&!tmdbChoices?.some(c=>c.id===draft?.settings.account_list_id)}
                  <option value={String(draft.settings.account_list_id)}>{tr("List #")}{draft.settings.account_list_id}</option>
                {/if}
                {#each tmdbChoices??[] as choice (choice.id)}
                  <option value={String(choice.id)}>{choice.name} ({choice.item_count}) · #{choice.id}</option>
                {/each}
              </select>
            </label>
          {:else if f.kind==='number'}
            {@const target=targetIdLabel(draft,f.name)}
            <label>{target??f.label}{f.required||target?' *':''}<input type="number" min={f.min??undefined} max={f.max??undefined} step="1" bind:value={draft.settings[f.name]}/></label>
          {:else}
            {#if peerChoices?.[f.name]}
              {@const values=String(draft.settings[f.name]??'').split(f.name==='root_folder_filter'?',':/[, ]/).map(v=>v.trim()).filter(Boolean)}
              <label>{tr("Add to")} {f.label}
                <select onchange={e=>{
                  const value=e.currentTarget.value;
                  if(draft&&value)draft.settings[f.name]=[...values,value].join(', ');
                  e.currentTarget.value='';
                }}>
                  <option value="">{peerChoices[f.name].length?tr('Choose from peer…'):tr('No choices on peer')}</option>
                  {#each peerChoices[f.name] as choice}
                    <option value={String(choice.value)} disabled={values.includes(String(choice.value))||String(choice.value).includes(',')}>
                      {choice.name}{typeof choice.value==='number'?` (#${choice.value})`:''}
                    </option>
                  {/each}
                </select>
              </label>
            {/if}
            <label>{f.label}{f.required?' *':''}<input type={f.kind==='url'?'url':'text'} autocomplete="off" spellcheck="false" bind:value={draft.settings[f.name]} oninput={()=>{if(f.name==='url')peerChoices=null;}}/></label>
          {/if}
          {#if f.help}<small>{f.help}</small>{/if}
          {#if impl.implementation==='mal'&&f.name==='redirect_uri'&&draft.settings.redirect_uri!==suggestedRedirect()}
            <button type="button" onclick={()=>{if(draft)draft.settings.redirect_uri=suggestedRedirect();}}>{tr("Use")} {suggestedRedirect()}</button>
          {/if}
        {/each}
        {#if impl.implementation==='sonarr'||impl.implementation==='radarr'}
          <button type="button" disabled={draftBlocked} onclick={loadPeerFilters}>{tr("Load peer profiles, tags and root folders")}</button>
        {/if}
        <fieldset class="scope" aria-label={tr("Defaults for added items")}>
          <legend>{tr("Defaults for added")} {draft.media==='tv'?'series':'movies'}</legend>
          <label>{tr("Quality profile")}
            <select aria-label={tr("Quality profile")} bind:value={draft.qualityProfileId}><option value="">{tr("Not set")}</option>{#each lookups.profiles[draft.media] as p (p.id)}<option value={String(p.id)}>{p.name}</option>{/each}</select>
          </label>
          <label>{tr("Root folder")}
            <select aria-label={tr("Root folder")} bind:value={draft.rootFolderId}><option value="">{tr("Not set")}</option>{#each lookups.roots[draft.media] as r (r.id)}<option value={String(r.id)}>{r.path}</option>{/each}</select>
          </label>
          <label>{tr("Monitor")}
            <select aria-label={tr("Monitor")} bind:value={draft.monitor}>{#each monitorOptions(draft.media) as o (o.value)}<option value={o.value}>{o.label}</option>{/each}</select>
          </label>
          {#if domainFields(draft.media).seriesType}
            <label>{tr("Monitor new seasons")}
              <select aria-label={tr("Monitor new seasons")} bind:value={draft.monitorNewItems}><option value="all">{tr("All")}</option><option value="none">{tr("None")}</option></select>
            </label>
            <label>{tr("Series type")}
              <select aria-label={tr("Series type")} bind:value={draft.seriesType}>{#each SERIES_TYPES as o (o.value)}<option value={o.value}>{o.label}</option>{/each}</select>
            </label>
          {/if}
          {#if domainFields(draft.media).seasonFolder}
            <label class="inline"><input type="checkbox" bind:checked={draft.seasonFolder}/> {tr("Use season folders")}</label>
          {/if}
          {#if domainFields(draft.media).minimumAvailability}
            <label>{tr("Minimum availability")}
              <select aria-label={tr("Minimum availability")} bind:value={draft.minimumAvailability}>{#each AVAILABILITIES as o (o.value)}<option value={o.value}>{o.label}</option>{/each}</select>
            </label>
          {/if}
          <label class="inline"><input type="checkbox" bind:checked={draft.enableAutomaticAdd}/> {tr("Enable automatic add")}</label>
          <label class="inline"><input type="checkbox" bind:checked={draft.searchOnAdd}/> {tr("Search on add")}</label>
          <label>{tr("Sync interval (minutes, at least")} {minimumInterval(impl,draft.settings,draft.media)})
            <input type="number" min={minimumInterval(impl,draft.settings,draft.media)} max="43200" step="1" bind:value={draft.intervalMinutes}/>
          </label>
          <div role="group" aria-label={tr("Tags")}>
            <small>{tr("Tags applied to added")} {draft.media==='tv'?'series':'movies'}</small>
            {#if tagSection.error}
              <div role="alert">
                <p>{tagSection.error}{tagSection.loaded?' Showing the tags loaded earlier.':''}</p>
                <button type="button" disabled={tagSection.loading} onclick={()=>void tagSection.load()}>{tr("Retry")} {draft.media==='tv'?tr('TV'):'movie'} {tr("tags")}</button>
              </div>
            {/if}
            {#if missing.length}<p>{missing.length} {tr("selected tag")}{missing.length===1?' is':'s are'} {tr("kept unchanged. IDs:")} {missing.join(', ')}.</p>{/if}
            {#if tagSection.loaded}
              {#each tagSection.items as t (t.id)}
                <label class="inline"><input type="checkbox" checked={draft.tagIds.includes(t.id)} onchange={()=>draft!.tagIds=toggleId(draft!.tagIds,t.id)}/> {t.label}</label>
              {:else}{#if !tagSection.error}<small>No {DOMAIN_LABELS[draft.media]} {tr("tags exist.")}</small>{/if}{/each}
            {:else if tagSection.loading}<small role="status">{tr("Loading")} {DOMAIN_LABELS[draft.media]} {tr("tags…")}</small>{/if}
          </div>
        </fieldset>
        <div class="actions">
          <button aria-keyshortcuts="Control+s Meta+s" type="submit" disabled={draftBlocked||(grantMode&&!tmdbRequest)}>{tr("Save")}</button>
          <button type="button" disabled={draftBlocked||grantMode} onclick={runTest}>{tr("Test")}</button>
          <button type="button" onclick={cancel}>{tr("Cancel")}</button>
        </div>
        {#if testing}<p role="status">{tr("Testing the list…")}</p>{/if}
        {#if testNote}<p role="status" aria-label={tr("Test result")}>{testNote}</p>{/if}
      </fieldset>
    </form>
  {/if}

  <section aria-label={tr("Import list exclusions")} aria-busy={exLoading||exBusy}>
    <h3>{tr("Exclusions")}</h3>
    <p>{tr("No import list will add an excluded title. TV exclusions use TVDB ids and movie exclusions TMDb ids.")}</p>
    {#if exError}<p role="alert" aria-label={tr("Exclusion error")}>{exError}</p>{/if}
    {#if exNotice}<p role="status" aria-label={tr("Exclusion notice")}>{exNotice}</p>{/if}
    <form class="add" onsubmit={e=>{e.preventDefault();void addExclusion();}} aria-label={tr("Add exclusion")}>
      <label>{tr("Media type")}
        <select aria-label={tr("Exclusion media type")} bind:value={exAdd.media}><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option></select>
      </label>
      <label>{exAdd.media==='tv'?tr('TVDB ID'):tr('TMDb ID')}<input inputmode="numeric" autocomplete="off" bind:value={exAdd.id}/></label>
      <label>{tr("Title")}<input autocomplete="off" bind:value={exAdd.title}/></label>
      <label>{tr("Year (optional)")}<input inputmode="numeric" autocomplete="off" bind:value={exAdd.year}/></label>
      <button type="submit" disabled={exBusy}>{tr("Add exclusion")}</button>
    </form>
    <label>{tr("Show exclusions for")}
      <select aria-label={tr("Exclusion media type filter")} value={exFilter} onchange={e=>setFilter(e.currentTarget.value)}>
        <option value="">{tr("All")}</option><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option>
      </select>
    </label>
    {#if exLoading}<p role="status">{tr("Loading exclusions…")}</p>
    {:else if !exLoaded}<button type="button" onclick={()=>gotoExPage(exPage)}>{tr("Retry loading exclusions")}</button>
    {:else}
    {#if exRows.length>0}
      <label class="inline"><input type="checkbox" disabled={exLoading||exBusy} checked={allSelected} onchange={e=>exSelected=e.currentTarget.checked?exRows.map(r=>r.id):[]}/> {tr("Select all on this page")}</label>
      <button type="button" disabled={exLoading||exBusy||exSelected.length===0||exSelected.length>IMPORT_LIST_MAX_BULK_DELETE} onclick={removeSelected}>{tr("Delete selected (")}{exSelected.length})</button>
    {/if}
    <ul class="list-items" aria-label={tr("Exclusions")}>
      {#each exRows as e (e.id)}
        <li>
          <label class="inline"><input type="checkbox" disabled={exLoading||exBusy} checked={exSelected.includes(e.id)} onchange={()=>exSelected=toggleId(exSelected,e.id)} aria-label={tr('Select {0}', { 0: e.title })}/> <strong>{e.title}</strong></label>
          <span class="badge">{DOMAIN_LABELS[e.media_type]}</span>
          <span class="meta">{e.media_type==='tv'?'TVDB':'TMDb'} {e.external_id}{e.year?`, ${e.year}`:''}</span>
          <button type="button" disabled={exLoading||exBusy} onclick={()=>removeExclusion(e)} aria-label={tr('Remove exclusion {0}', { 0: e.title })}>{tr("Remove")}</button>
        </li>
      {:else}<li>{tr("No exclusions.")}</li>{/each}
    </ul>
    <div class="actions">
      <button type="button" disabled={exPage===0||exLoading} onclick={()=>gotoExPage(exPage-1)}>{tr("Previous exclusions")}</button>
      <span>{tr("Page")} {exPage+1} of {pageCount(exTotal,PAGE)} ({exTotal} {tr("exclusion")}{exTotal===1?'':'s'})</span>
      <button type="button" disabled={exPage+1>=pageCount(exTotal,PAGE)||exLoading} onclick={()=>gotoExPage(exPage+1)}>{tr("Next exclusions")}</button>
    </div>
    {/if}
  </section>
</section>
<style>
  section{margin-top:1.5rem;min-width:0}fieldset{display:grid;gap:.6rem;margin-top:1rem;border:1px solid #cbd5de;padding:1rem;min-width:0}label{display:grid;gap:.2rem;min-width:0}label.inline{display:flex;gap:.4rem;align-items:center;flex-wrap:wrap}input[type=text],input[type=url],input[type=password],input[type=number],input:not([type]),select{max-width:40rem;width:100%;box-sizing:border-box}[role=alert]{border-left:3px solid #a12637;padding-left:.75rem;color:var(--danger, #a12637);overflow-wrap:anywhere}button{min-height:2.5rem}.list-items{padding-left:0;list-style:none}.device{display:grid;gap:.3rem}.code-row{display:flex;gap:.6rem;align-items:center;flex-wrap:wrap}.user-code{font-size:1.4em;letter-spacing:.12em;padding:.1rem .5rem;border:1px solid #cbd5de;background:var(--panel, #fff)}.list-items li{margin:.6rem 0;padding:.6rem;border:1px solid #dde3e8;overflow-wrap:anywhere}.head{display:flex;gap:.4rem;flex-wrap:wrap;align-items:center}.badge{border:1px solid #cbd5de;border-radius:.6rem;padding:0 .5rem;font-size:.85em;color:var(--muted, #3d4f5c)}.meta{color:var(--muted, #5b6e7c);margin:.3rem 0}.actions{display:flex;gap:.6rem;flex-wrap:wrap;align-items:center}.toolbar{margin:.5rem 0}.sub{margin-top:.6rem;padding:.5rem;background:var(--panel, #f4f7f9)}form.add{display:flex;gap:.6rem;flex-wrap:wrap;align-items:end;margin:1rem 0}form.add label{flex:1 1 10rem}
</style>
