<script lang="ts">
  import { refreshOn } from './realtime';
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { formatSeconds } from './instant';
  import {onMount,untrack,tick} from 'svelte';
  import {getHealth,getHealthOverview,getHealthRequestObservation,healthRequestProgress,listHealthCommands,getHealthCommand,createHealthCommand,cancelHealthCommand,getHealthTransitions} from './api';
  import type {HealthRequestObservation} from './api';
  import {distinctTransitions,watchHealthEvents,type HealthStreamStatus} from './health-stream.ts';
  import type {ApiPage,HealthSnapshot,HealthCommand,HealthAdmission,HealthTransitions,HealthScope,HealthIdentity,CommandStatus,MediaDomain} from './api.generated';

  const tr = useTranslation();
  let {active=true,onsettings=()=>{}}:{active?:boolean;onsettings?:(domain:MediaDomain)=>void}=$props();
  let scope=$state<HealthScope>('all'),offset=$state(0),historyOffset=$state(0),status=$state<CommandStatus|''>('');
  let snapshot=$state<HealthSnapshot|null>(null),history=$state<ApiPage<HealthCommand>|null>(null),detail=$state<HealthCommand|null>(null),detailId=$state('');
  let requestObservation=$state<HealthRequestObservation|null>(null),requestReadError=$state('');
  let transitions=$state<HealthTransitions|null>(null),cursor=$state(0),gap=$state(false);
  let streamStatus=$state<HealthStreamStatus>('connecting');
  let streamCursor:number|undefined, stopStream:(()=>void)|undefined, refreshPending=false;
  let snapshotError=$state(''),historyError=$state(''),detailError=$state(''),transitionError=$state(''),mutationError=$state(''),notice=$state('');
  let reading=$state(false),mutating=$state(false),unknown=$state<'admission'|'cancel'|null>(null),unknownId=$state('');
  // ponytail: eight retained manual requests; explicitly dismiss reviewed tracking before adding more.
  let requests=$state<{number:number;admission:HealthAdmission;cancelled?:boolean}[]>([]),requestNumber=0;
  let alive=false,version=0,timer:ReturnType<typeof setTimeout>|undefined;
  const identity=(value:HealthIdentity)=>`${value.scope}:${value.check_key}`;
  const scopeNames:Record<HealthScope,string>={all:'All checks',tv:'TV',movies:'Movies',system:'System'};
  function checkName(key:HealthIdentity) {
    // It covers import folders as well as client path mappings.
    const label=key.check_key==='remote_path_mapping'?'download and import folders':key.check_key.replaceAll('_',' ').replace(/\brss\b/g,'RSS');
    return `${scopeNames[key.scope]} · ${label}`;
  }
  let issuesOnly=$state(true), displayedIssuesOnly=$state(true);
  let coverageHeading = $state<HTMLHeadingElement>();
  let focusPageVersion = -1;
  function checkPage(next:number) {
    focusPageVersion=version+1;
    offset=next;
    changed();
  }
  const date=(value:number|null)=>value===null?'Not recorded':formatSeconds(value);
  const terminal=(command:HealthCommand)=>['succeeded','failed','cancelled'].includes(command.status);
  const safeLink=(value:string)=>/^https?:\/\//i.test(value)?value:null;
  const issueFor=(key:HealthIdentity)=>snapshot?.issues.find(issue=>identity(issue.identity)===identity(key));
  function priority(check:HealthSnapshot['checks'][number]) {
    const issue=issueFor(check.identity);
    if (check.last_error || check.evaluation==='failed') return 0;
    if (issue && check.evaluation==='current') return issue.severity==='error' ? 0 : 1;
    if (issue) return 2;
    return check.evaluation==='current' ? 4 : 3;
  }
  const orderedChecks=$derived((snapshot?.checks ?? [])
    .filter(check=>!displayedIssuesOnly || priority(check)<=2)
    .sort((a,b)=>priority(a)-priority(b)));
  function tokenStatus({admission,cancelled}:{admission:HealthAdmission;cancelled?:boolean}){
    if(!snapshot||snapshotError)return 'Unverified — refresh the requested checks.';
    if(requestReadError)return `Unverified — ${requestReadError}`;
    const {waiting,skipped,failed}=healthRequestProgress(admission,requestObservation,snapshot.lifecycle.epoch);
    if(waiting)return `Not yet verified — ${waiting} of ${admission.selection.length} requested checks have no result yet.`;
    const stopped=skipped?`${cancelled?'Cancelled':'Finished'}. ${skipped} of ${admission.selection.length} requested checks didn't run and keep their earlier results.`:'';
    if(stopped&&!failed.length)return stopped;
    if(!failed.length)return 'Requested generations observed in the current epoch.';
    return `${stopped||'Finished.'} ${failed.length===1?'1 check':`${failed.length} checks`} couldn't run: ${failed.map(token=>checkName(token.identity)).join(', ')}.`;
  }
  // A check that never ran looks the same after a cancellation and after a run that gave up. Only the
  // run itself knows. A request behind an active run has no run of its own to ask.
  async function readOutcomes(observed:HealthRequestObservation|null,epoch:string){
    await Promise.all(requests.map(async request=>{
      const {admission}=request;
      if(request.cancelled!==undefined||!('command_id' in admission))return;
      const {waiting,skipped}=healthRequestProgress(admission,observed,epoch);
      if(waiting||!skipped)return;
      const run=await getHealthCommand(admission.command_id);
      if(run.ok&&terminal(run.data))request.cancelled=run.data.status==='cancelled';
    }));
  }
  function stopReading(){
    ++version;
    clearTimeout(timer);
    stopStream?.();
    stopStream=undefined;
    refreshPending=false;
  }
  function subscribe(after:number){
    if(stopStream)return;
    streamCursor??=after;
    stopStream=watchHealthEvents(streamCursor,state=>streamStatus=state,(next,missed)=>{
      streamCursor=next;
      if(missed){
        gap=true;
        // A restore can invalidate even the manually selected history page.
        if(cursor!==0){cursor=0;transitions=null;++version;}
      }
      // Coalesce replay bursts without dropping an event that arrived between
      // reading the first snapshot page and the last. Never replay a mutation.
      if(reading||mutating)refreshPending=true;
      else void refresh();
    });
  }
  function schedule(){
    clearTimeout(timer);
    if(alive&&active&&!document.hidden)timer=setTimeout(()=>void refresh(),refreshPending?0:5000);
  }
  async function refresh(){
    if(!alive||!active||document.hidden||reading||mutating)return;
    clearTimeout(timer);refreshPending=false;reading=true;const ticket=version,id=detailId;
    const [health,commands,events,selected]=await Promise.all([issuesOnly?getHealthOverview(scope):getHealth(scope,offset),listHealthCommands(scope,historyOffset,status),getHealthTransitions(cursor),id?getHealthCommand(id):Promise.resolve(null)]);
    const observed=requests.length&&health.ok&&ticket===version
      ? issuesOnly && scope==='all'
        ? {ok:true as const,data:{epoch:health.data.lifecycle.epoch,checks:health.data.checks}}
        : await getHealthRequestObservation(scope==='all'&&offset===0?health.data:undefined)
      : null;
    if(observed?.ok&&health.ok)await readOutcomes(observed.data,health.data.lifecycle.epoch);
    reading=false;
    if(!alive)return;
    if(ticket!==version||!active||document.hidden){if(active&&!document.hidden)void refresh();return;}
    if(health.ok){snapshot=health.data;displayedIssuesOnly=issuesOnly;snapshotError='';}else snapshotError=health.error;
    requestObservation=observed?.ok?observed.data:null;requestReadError=observed&&!observed.ok?observed.error:'';
    if(commands.ok){history=commands.data;historyError='';}else historyError=commands.error;
    const journal=events.ok?distinctTransitions(events.data):null;
    if(journal){transitions=journal;gap=gap||journal.gap;transitionError='';}
    else transitionError=events.ok?'Invalid event page':events.error;
    subscribe(journal?.latest_sequence??0);
    if(selected){
      if(selected.ok){detail=selected.data;detailError='';if(unknown==='cancel'&&unknownId===id&&terminal(selected.data)){notice=`Cancellation outcome was unknown; recorded batch now ${selected.data.status}. This is readback, not a replay.`;unknown=null;unknownId='';}}
      else detailError=selected.status===404?'Batch unknown or pruned; cancellation is not confirmed.':selected.error;
    }
    schedule();
    // Paging removes the pressed button during the read. Restore keyboard
    // position only if the user has not moved on while it was loading.
    if(ticket===focusPageVersion) {
      focusPageVersion=-1;
      await tick();
      if(alive && active && ticket===version && document.activeElement===document.body) coverageHeading?.focus();
    }
  }
  function changed(){++version;clearTimeout(timer);void refresh();}
  function changeScope(next:HealthScope){scope=next;offset=0;historyOffset=0;snapshot=null;history=null;changed();}
  function inspect(command:HealthCommand){if(mutating)return;detailId=command.id;detail=command;detailError='';changed();}
  async function admit(){
    if(reading||mutating||unknown||requests.length>=8)return;
    mutating=true;clearTimeout(timer);mutationError='';notice='';const result=await createHealthCommand(scope);mutating=false;
    if(!alive)return;
    if(result.ok){requests=[...requests,{number:++requestNumber,admission:result.data}];notice=`Health request ${result.data.outcome.replaceAll('_',' ')}. Requested generations require their own observation.`;detailId=result.data.outcome==='pending'?result.data.active_command_id:result.data.command_id;detail=null;}
    else{mutationError=`${result.error}${result.code?` (${result.code})`:''}`;if(result.status===undefined||result.status>=500)unknown='admission';}
    changed();
  }
  async function cancel(command:HealthCommand){
    if(reading||mutating||unknown)return;
    if(!await confirmAction(`Cancel entire health batch ${command.id}?\nMembers: ${command.members.map(member=>identity(member.identity)).join(', ')}.\nThis also cancels coalesced requests and automatic work, including any members added before cancellation. Previous observations and newer pending generations remain. Choose Cancel to keep running.`))return;
    mutating=true;clearTimeout(timer);mutationError='';notice='';detailId=command.id;
    const result=await cancelHealthCommand(command.id);mutating=false;if(!alive)return;
    if(result.ok){detail=result.data;notice=result.data.status==='cancelled'?'The health run was cancelled. Checks keep their earlier results.':`Batch ${command.id}: ${result.data.status}. Previous observations and newer pending generations remain.`;}
    else{mutationError=`${result.error}${result.code?` (${result.code})`:''}`;if(result.status===undefined||result.status>=500){unknown='cancel';unknownId=command.id;}}
    changed();
  }
  $effect(()=>{const shown=active;untrack(()=>{stopReading();if(shown)void refresh();});});
  onMount(()=>{
    alive=true;
    void refresh();
    const visibility=()=>{stopReading();if(!document.hidden&&active)void refresh();};
    const unsubscribe = refreshOn(['health'], refresh);
    document.addEventListener('visibilitychange',visibility);
    return()=>{unsubscribe(); alive=false;stopReading();document.removeEventListener('visibilitychange',visibility);};
  });
</script>

<section aria-labelledby="health-heading" aria-busy={reading||mutating}>
  <h1 id="health-heading">{tr("Health")}</h1>
  <p>{tr("Cached results cover registered checks only. Refresh reads results without running checks.")}</p>
  {#if streamStatus==='stale'}
    <div role="alert">
      <p>{tr("Live health updates have been disconnected for over three minutes. Results may be stale. Polling and reconnect attempts continue.")}</p>
      <button onclick={()=>window.location.reload()}>{tr("Reload page")}</button>
    </div>
  {:else}
    <p role="status" aria-label={tr("Health connection")}>{streamStatus==='live'?tr('Live health updates connected.'):streamStatus==='retrying'?tr('Live health updates interrupted. Polling every five seconds while reconnecting.'):tr('Connecting to live health updates…')}</p>
  {/if}
  <div class="controls"><label>{tr("Health scope")}<select value={scope} onchange={event=>changeScope(event.currentTarget.value as HealthScope)} disabled={mutating}><option value="all">{tr("All registered scopes")}</option><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option><option value="system">{tr("System")}</option></select></label><button disabled={reading||mutating} onclick={()=>void refresh()}>{tr("Refresh health")}</button><button disabled={reading||mutating||!!unknown||requests.length>=8} onclick={admit}>{tr("Run")} {scope} {tr("health checks")}</button></div>
  <label class="issue-filter"><input type="checkbox" checked={issuesOnly} disabled={mutating}
    onchange={event=>{issuesOnly=event.currentTarget.checked;checkPage(0);}} />
    Show issues and failed checks across all pages</label>
  {#if mutating}<p role="status">{tr("Submitting health request…")}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if mutationError}<p role="alert">{mutationError}</p>{/if}
  {#if unknown}<div role="alert"><p>{tr("Outcome unknown; inspect recorded work before requesting again. No automatic mutation retry is performed.")}</p>{#if unknown==='admission'}<p>{tr("The lost response had no confirmed generation tokens; later snapshots cannot identify that request.")}</p>{/if}<button disabled={reading||mutating} onclick={()=>void refresh()}>{tr("Inspect recorded work")}</button><button disabled={reading||mutating} onclick={()=>{unknown=null;unknownId='';notice='A further manual request will be new work, not a retry of the unknown request.';}}>{tr("I reviewed recorded work; allow a new request")}</button></div>{/if}
  {#if requests.length}<section aria-label="Manual health requests"><h2>{tr("Manual requests")}</h2><p>{tr("Tracking survives workspace navigation, but ends when this page is reloaded. Requested checks are read across pages; these observations are not an atomic system snapshot. Batch success alone does not establish that a later request was covered.")}</p>{#each requests as request (request.number)}<article><h3>{tr("Request")} {request.number}: {scopeNames[request.admission.requested_scope]}</h3><p>{tokenStatus(request)}</p><ul>{#each request.admission.selection as token (identity(token.identity))}<li>{identity(token.identity)}{tr(": requested generation")} {token.generation}</li>{/each}</ul><button onclick={()=>requests=requests.filter(item=>item.number!==request.number)}>{tr("Dismiss request")} {request.number} tracking</button></article>{/each}<p>{tr("Dismissing tracking does not cancel any work.")}</p></section>{/if}
  {#if snapshotError}<p role="alert">{tr("Health read failed:")} {snapshotError}{tr(". Retained observations may be stale.")}</p>{/if}
  {#if !snapshot}<p>{reading?tr('Reading health…'):'No health snapshot loaded.'}</p>{:else}
    <section aria-label={tr("Registered check coverage")}>
      <h2 bind:this={coverageHeading} tabindex="-1">{displayedIssuesOnly ? (scope==='all' ? tr('Issues and failed checks') : scopeNames[scope]+' issues and failed checks') : scopeNames[scope]}</h2>
      <p>{snapshot.summary.current} of {snapshot.summary.total} {tr("checks current.")}
        {snapshot.summary.failed} {tr("failed to run,")} {snapshot.summary.stale} {tr("stale,")} {snapshot.summary.never_run} {tr("never evaluated.")}</p>
    {#if snapshot.summary.total===0}<p>{tr("No registered checks in this scope.")}</p>{:else if !snapshotError&&snapshot.summary.current===snapshot.summary.total&&snapshot.summary.failed===0&&snapshot.summary.non_ok===0}<p>{tr("No current issues in registered checks.")}</p>{/if}
    {#if displayedIssuesOnly}
      <p>{snapshot.issues.length} cached issues across this scope.
        {#if snapshot.total>16}{tr("Pages are read separately and can change during refresh.")}{/if}</p>
    {:else if snapshot.summary.non_ok}
      <p class="more">{snapshot.issues.length} of {snapshot.summary.non_ok} {tr("cached issues on this page.")}
        {#if snapshot.summary.non_ok>snapshot.issues.length}{tr("Check other pages or narrow the health scope.")}{/if}
      </p>
    {/if}
    {#if !displayedIssuesOnly && (snapshot.total>16 || snapshot.offset>0)}
      {@const pageOffset=snapshot.offset}
      {#key pageOffset}
        <nav aria-label={tr("Check pages")} class="controls">
          <button disabled={mutating||issuesOnly||pageOffset===0} onclick={()=>checkPage(Math.max(0,pageOffset-16))}>{tr("Previous checks")}</button>
          <button disabled={mutating||issuesOnly||pageOffset+16>=snapshot.total||pageOffset>=127} onclick={()=>checkPage(Math.min(127,pageOffset+16))}>{tr("Next checks")}</button>
          <span>{tr("Page")} {Math.floor(pageOffset/16)+1} of {Math.ceil(snapshot.total/16)}</span>
        </nav>
      {/key}
    {/if}
    {#if snapshot.lifecycle.schedule_error}<p role="alert">{tr("Scheduler error:")} {snapshot.lifecycle.schedule_error}</p>{/if}
    <div class="checks">
      {#each orderedChecks as check (identity(check.identity))}
        {@const issue=issueFor(check.identity)}
        <article aria-label={checkName(check.identity)} class:problem={priority(check)<=2} class:critical={priority(check)===0 || issue?.severity==='error'}>
          <h3>{checkName(check.identity)} — {check.evaluation.replaceAll('_',' ')}</h3>
          {#if check.last_error}<p role="alert">{tr("Evaluation error:")} {check.last_error}{tr(". Any previous observation is retained.")}</p>{/if}
          {#if issue}
            <p>{issue.severity}: {issue.message}</p>
            {#if issue.reason==="season_folder_naming"}<a href="#/settings/naming">{tr("Open Naming")}</a>
            {:else if safeLink(issue.wiki_url)}<a href={safeLink(issue.wiki_url)} target="_blank" rel="noopener noreferrer">{tr("Check help")}</a>{/if}
          {:else}
            <p class="quiet">{tr("No cached issue.")}</p>
          {/if}
          {#if check.identity.check_key==='completed_download_handling'&&(check.identity.scope==='tv'||check.identity.scope==='movies')}
            <button onclick={()=>onsettings(check.identity.scope as MediaDomain)}>{tr("Open")} {check.identity.scope} {tr("completed-download settings")}</button>
          {/if}
          <details>
            <summary>{tr("Diagnostics")}</summary>
            <p>{tr("Check")} <code>{identity(check.identity)}</code></p>
            {#if issue}<p>{tr("Reason")} <code>{issue.reason}</code></p>{/if}
            <p>{check.checked_at===null?tr('Never evaluated'):`Checked ${date(check.checked_at)}; observed generation ${check.observed_generation}, epoch ${check.observed_epoch}`}</p>
            <p>{tr("Current generation")} {check.generation}{tr("; pending reason bits")} {check.pending_reasons}; due {date(check.due_at)}{tr(". Startup:")} {check.startup?'yes':'no'}{tr("; scheduled:")} {check.scheduled?'yes':'no'}.</p>
          </details>
        </article>
      {:else}
        {#if !displayedIssuesOnly}
          <p>{tr("No checks on this page. Scoped summary above covers all registered checks.")}</p>
        {:else if snapshot.summary.total && snapshot.summary.current!==snapshot.summary.total}
          <p>{tr("No cached issues or failed checks to display. Clear the filter to review checks awaiting evaluation.")}</p>
        {/if}
      {/each}
    </div>
    <details><summary>{tr("Registry diagnostics")}</summary>
      <p>{tr("Registered identities:")} {snapshot.coverage.identities.map(identity).join(', ')||tr('None')}</p><p>{tr("Pending generations:")} {snapshot.pending_keys.map(token=>`${identity(token.identity)}=${token.generation}`).join(', ')||tr('None recorded')}</p>
    </details>
    </section>
    <details><summary>{tr("Lifecycle diagnostics")}</summary>
    <section aria-label={tr("Health lifecycle")}><h2>{tr("Lifecycle")}</h2><dl><dt>Epoch</dt><dd>{snapshot.lifecycle.epoch}</dd><dt>{tr("Started")}</dt><dd>{date(snapshot.lifecycle.started_at)}</dd><dt>{tr("Grace phase")}</dt><dd>{snapshot.lifecycle.grace_phase}</dd><dt>{tr("Grace recheck due")}</dt><dd>{date(snapshot.lifecycle.grace_due_at)}</dd><dt>{tr("Next scheduled checks")}</dt><dd>{date(snapshot.lifecycle.next_scheduled_at)}</dd><dt>{tr("Last successful batch completion")}</dt><dd>{date(snapshot.lifecycle.last_batch_completed_at)} {tr("— selected work only, not all checks.")}</dd></dl><p>{tr("Grace expires only after its successful recheck, not merely when the due time passes.")}</p></section>
    </details>
    <section aria-label={tr("Global active health batch")}><h2>{tr("Global active batch")}</h2>{#if snapshot.active_command}{@const batch=snapshot.active_command}<p>{batch.id}: {batch.status}{tr(". This batch is global, independent of the selected scope.")}</p><ul>{#each batch.members as member (identity(member.identity))}<li>{identity(member.identity)} — admitted {member.admitted_generation}{tr(", captured")} {member.captured_generation??'not yet'}</li>{/each}</ul><button disabled={mutating} onclick={()=>inspect(batch)}>{tr("Inspect active batch")}</button><button disabled={reading||mutating||!!unknown} onclick={()=>cancel(batch)}>{tr("Cancel entire active batch")}</button>{:else}<p>{tr("No active health batch recorded.")}</p>{/if}</section>
  {/if}
  <section aria-label="Health command history"><h2>Retained command history</h2><p>{tr("Membership filtered by")} {scope}{tr(". New work and retention can shift pages.")}</p><label>{tr("Health command status")}<select value={status} disabled={mutating} onchange={event=>{status=event.currentTarget.value as CommandStatus|'';historyOffset=0;history=null;changed();}}><option value="">{tr("All statuses")}</option>{#each ['queued','running','retry_wait','succeeded','failed','cancelled'] as state}<option value={state}>{state}</option>{/each}</select></label>{#if historyError}<p role="alert">{tr("History read failed:")} {historyError}. Retained history shown.</p>{/if}{#if history}<p>{history.total} {tr("matching retained batches.")}</p><ul>{#each history.items as command (command.id)}<li><button disabled={mutating} onclick={()=>inspect(command)}>{tr("Inspect batch")} {command.id}</button> {command.status} — {command.members.map(member=>identity(member.identity)).join(', ')}</li>{:else}<li>{tr("No batches on this page.")}</li>{/each}</ul><div class="controls"><button disabled={mutating||historyOffset===0} onclick={()=>{historyOffset=Math.max(0,historyOffset-20);history=null;changed();}}>{tr("Previous batches")}</button><button disabled={mutating||historyOffset+20>=history.total||historyOffset>=128} onclick={()=>{historyOffset=Math.min(128,historyOffset+20);history=null;changed();}}>{tr("Next batches")}</button><button disabled={mutating||historyOffset===0} onclick={()=>{historyOffset=0;history=null;changed();}}>{tr("Newest batches")}</button></div>{/if}</section>
  {#if detailId}<section aria-label={tr("Health batch detail")}><h2>{tr("Batch")} {detailId}</h2>{#if detailError}<p role="alert">{detailError} {tr("Retained detail may be stale.")}</p>{/if}{#if detail}<p>{detail.status}{tr("; priority")} {detail.priority}{tr("; attempts")} {detail.attempts}{tr("; error")} {detail.error_code??'none recorded'}.</p><p>{tr("Created")} {date(detail.created_at)}{tr("; started")} {date(detail.started_at)}{tr("; completed")} {date(detail.completed_at)}{tr("; next attempt")} {terminal(detail)?'none':date(detail.next_attempt_at)}; epoch {detail.epoch}{tr("; grace work")} {detail.is_grace?'yes':'no'}.</p><ul>{#each detail.members as member (identity(member.identity))}<li>{identity(member.identity)}{tr(": admitted generation")} {member.admitted_generation}{tr("; captured")} {member.captured_generation??'not yet'}{tr("; captured reasons")} {member.captured_reasons??'not yet'}; due {date(member.captured_due_at)}</li>{/each}</ul>{#if !terminal(detail)}<button disabled={reading||mutating||!!unknown||!!detailError} onclick={()=>cancel(detail!)}>{tr("Cancel entire inspected batch")}</button>{/if}{/if}</section>{/if}
  <section aria-label={tr("Health diagnostic transitions")}><h2>{tr("Diagnostic transitions — all scopes")}</h2><p>{tr("Bounded retained issue/restored events, not delivered notifications or a complete audit trail. Restored events describe the previous issue.")}</p>{#if gap}<p role="alert">{tr("Retention gap observed: earlier transitions are unavailable.")}</p>{/if}{#if transitionError}<p role="alert">{tr("Transition read failed:")} {transitionError}{tr(". Retained events shown.")}</p>{/if}{#if transitions}<p>{tr("Oldest retained:")} {transitions.oldest_retained_sequence??'none'}{tr("; latest:")} {transitions.latest_sequence??'none'}{tr("; showing after")} {cursor}.</p><ul>{#each transitions.items as event (event.event_id)}<li>#{event.sequence}: {event.kind} — {identity(event.issue.identity)}, {event.issue.severity}: {event.issue.message}; {date(event.created_at)}; {event.in_grace?'in grace':'outside grace'}{tr(". Batch")} {event.command_id}.</li>{:else}<li>{tr("No transitions on this page.")}</li>{/each}</ul><div class="controls"><button disabled={mutating||cursor===0} onclick={()=>{cursor=0;transitions=null;changed();}}>{tr("Oldest retained events")}</button><button disabled={mutating||transitions.latest_sequence===null||transitions.next_cursor>=transitions.latest_sequence} onclick={()=>{cursor=transitions!.next_cursor;transitions=null;changed();}}>{tr("Newer events")}</button></div>{/if}</section>
</section>
<style>
  .issue-filter{margin-top:.5rem}
  .issue-filter input[type="checkbox"]{min-width:24px;min-height:24px}
  .checks{margin-top:.7rem;display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,22rem),1fr));gap:.5rem}
  .checks article{background:white;margin:0;padding:.7rem;min-width:0}
  .checks .problem{grid-column:1/-1;border-left:4px solid #ad630c}
  .checks .critical{border-left-color:#a02837}
  .checks h3,.checks p{margin:0 0 .25rem}
  .checks h3{font-size:1rem}
  .checks a{margin-right:.8rem}
  .quiet,summary{font-size:.9rem;color:var(--muted, #395468)}
  summary{cursor:pointer;overflow-wrap:anywhere;padding-block:.45rem}
  .more{font-weight:600}

  section{margin-block:1.5rem}article{border:1px solid #7776;border-radius:.4rem;padding:1rem;margin-block:.75rem}h3{overflow-wrap:anywhere}p,dd,li{overflow-wrap:anywhere}.controls{display:flex;gap:.75rem;flex-wrap:wrap;align-items:end}label{display:grid;gap:.3rem}button,select{min-height:2.5rem}dl{display:grid;grid-template-columns:minmax(8rem,1fr) 3fr;gap:.5rem}dd{margin:0}[role=alert]{border-left:3px solid #d98428;padding-left:.75rem}@media(max-width:600px){dl{grid-template-columns:1fr}dd{margin-bottom:.5rem}}
</style>
