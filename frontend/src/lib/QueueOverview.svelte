<script lang="ts">
  import { useTranslation } from './i18n';
  import { staleWarning } from './queue-refresh';
  import { formatSeconds } from './instant';
  import type { Snippet } from 'svelte';
  import QueueFacts from './QueueFacts.svelte';
  import { importExternal } from './queue-import';
  import { controlDownload, removeExternal } from './api';
  import PendingReleases from './PendingReleases.svelte';
  import InteractiveImportModal from './InteractiveImportModal.svelte';
  import PathPicker from './PathPicker.svelte';
  import SavedViews from './SavedViews.svelte';
  import { importReasons, refusedByProfile } from './release-reasons';
  import { reason, statusLabel } from './download-status';
  import TransferProgress from './TransferProgress.svelte';
  import {savedQueueView, type QueueView} from './saved-views';
  import { failurePolicy, markQueueFailed, recoverDownloadFailure, getQueueSnapshot, listQueueClients, processDownloads } from './api';
  import type { MediaDomain, QueueObservation, QueueSnapshot, RefreshSchedule } from './api.generated';
  import { hashFor, receiptHash, scanHash } from './routes';
  import { targetLabel } from './target-label';

  const tr = useTranslation();

  type RefreshScope = Pick<QueueSnapshot, 'target' | 'provider_revision'>;
  type Scope = RefreshScope & { domain: MediaDomain; key: string; name: string; media: string; snapshot?: QueueSnapshot; error?: string };
  let { schedules, providerVersion, clientControls, disabled, onrefresh }: {
    schedules: RefreshSchedule[];
    providerVersion: number;
    clientControls: Snippet<[QueueSnapshot, QueueObservation, string, boolean]>;
    disabled: boolean;
    onrefresh: (scope: RefreshScope) => void;
  } = $props();
  let scopes = $state<Scope[]>([]), error = $state(''), busy = $state(false);
  let offset = $state(0), total = $state(0), limit = $state(0), refresh = $state(0);
  let marking = $state(false), markError = $state(''), markNotice = $state('');
  let selected = $state<string[]>([]), paths = $state<Record<string,string>>({});
  let scans = $state<{name:string; href:string}[]>([]);
  let interactiveImport = $state<{ domain: MediaDomain; folder?: string; downloadId?: string | null; title?: string } | null>(null);
  const keyFor = (snapshot:QueueSnapshot, row:QueueObservation) => snapshot.command_id + ':' + row.download.hash;
  type Action = 'remove_delete' | 'remove_keep' | 'import';
  function allowed(snapshot:QueueSnapshot, row:QueueObservation, action:Action) {
    if (!snapshot.command_id || snapshot.target.media_type !== row.download.domain || row.last_control?.status === 'pending') return false;
    if (action !== 'import') return row.client_actions.includes(action);
    return row.download.completed && !row.failed && (!row.processing || row.processing === 'cancelled' ||
      (row.processing === 'blocked' && !row.import_reasons.includes('downloaded_scan_incomplete')));
  }
  async function batch(snapshot:QueueSnapshot, rows:QueueObservation[], action:Action, blocklist = false) {
    const {target, provider_revision, command_id} = snapshot;
    if (marking || disabled || busy || !command_id || !rows.length || !rows.every(row => allowed(snapshot,row,action))) return;
    const sources = rows.map(row => action === 'import' && !row.receipt_id ? paths[keyFor(snapshot,row)] : null);
    const names = rows.map((row,i) => row.download.name + (sources[i] ? ' — ' + sources[i] : '')).join('\n');
    const effect = action === 'import' ? 'Import with the configured policy for tracked jobs and copy matching files from the specified paths for untracked jobs?'
      : action === 'remove_delete' ? 'Remove these jobs and permanently delete their files? This cannot be undone.'
      : 'Remove these jobs and keep their files?';
    if (!window.confirm(effect + (blocklist ? ' Block these releases from future searches.' : '') + '\n\n' + names)) return;
    marking = true;
    markError = markNotice = '';
    scans = [];
    let accepted = 0;
    const errors:string[] = [];
    try {
      const ids = rows.flatMap(row => row.receipt_id ? [row.receipt_id] : []);
      if (action === 'import' && ids.length) {
        const result = await processDownloads({...target, provider_revision, receipt_ids:ids});
        if (result.ok) accepted += ids.length;
        else errors.push('Tracked imports: ' + result.error);
      }
      for (const [i,row] of rows.entries()) {
        const {name,hash} = row.download;
        if (action === 'import') {
          if (row.receipt_id) continue;
          const result = await importExternal(target.media_type, sources[i]!);
          if (!result.ok) { errors.push(name + ': ' + result.error); continue; }
          scans.push({name,href:scanHash(target.media_type,result.data)});
        } else {
          const input = {target,provider_revision,command_id,action};
          const result = row.receipt_id ? await controlDownload(row.receipt_id,{...input,blocklist}) : await removeExternal({...input,hash});
          if (!result.ok) { errors.push(name + ': ' + result.error); continue; }
        }
        accepted++;
      }
      markNotice = `${accepted} of ${rows.length} requests accepted. Refresh downloads to check the results.`;
      if (errors.length) markError = errors.join(' · ') + ' Check these jobs before trying again.';
      selected = selected.filter(id => !rows.some(row => keyFor(snapshot,row) === id));
      refresh++;
    } finally { marking = false; }
  }
  async function mark(snapshot: QueueSnapshot, item: QueueObservation) {
    if (marking || !item.can_mark_failed || !item.receipt_id || !item.association || !snapshot.command_id) return;
    marking = true;
    markNotice = markError = '';
    try {
      const { provider_id, media_type } = snapshot.target;
      const policy = await failurePolicy(provider_id, media_type);
      if (!policy.ok) { markError = policy.error; return; }
      if (policy.data.provider_revision !== snapshot.provider_revision) {
        markError = 'The client changed. Refresh downloads before marking a failure.';
        return;
      }
      const actions = [
        policy.data.blocklist ? 'Block this title.' : 'Block only this release from its indexer.',
        policy.data.retry ? 'Request an automatic replacement search.' : 'Do not search. Another release can still be downloaded later.'
      ];
      if (!window.confirm(`Mark ${item.download.name} (${targetLabel(item.association, item.association_name)}) as failed? This prevents import from this receipt and cannot be undone. ${actions.join(' ')} The client job and files will remain in place.`)) return;
      const result = await markQueueFailed({
        receipt_id: item.receipt_id, target: item.association, command_id: snapshot.command_id,
        provider_id, media_type, provider_revision: snapshot.provider_revision,
        policy_revision: policy.data.revision, confirm: true
      });
      if (result.ok) markNotice = 'Download marked failed. Client job and files retained.';
      else markError = result.error + ' Check the refreshed queue and failure history before retrying.';
      refresh++;
    } finally { marking = false; }
  }
  async function replace(snapshot: QueueSnapshot, item: QueueObservation) {
    if (marking || !item.can_replace || !item.receipt_id || !item.association || !snapshot.command_id) return;
    marking = true;
    markNotice = markError = '';
    try {
      const { provider_id, media_type } = snapshot.target;
      const policy = await failurePolicy(provider_id, media_type);
      if (!policy.ok) { markError = policy.error; return; }
      const result = await recoverDownloadFailure({
        action: 'retry',
        receipt: {
          receipt_id: item.receipt_id, target: item.association, command_id: snapshot.command_id,
          provider_id, media_type, provider_revision: snapshot.provider_revision,
          policy_revision: policy.data.revision, confirm: true
        }
      });
      if (result.ok) markNotice = `Searching for a replacement for ${item.download.name}.`;
      else markError = `A replacement search for ${item.download.name} was not confirmed: ${result.error} Check the refreshed failure history before trying again.`;
      refresh++;
    } finally { marking = false; }
  }
  async function retryImport(snapshot: QueueSnapshot, item: QueueObservation, anyway = false) {
    if (marking || !item.receipt_id) return;
    if (anyway && !window.confirm(`Import ${item.download.name} although the profile refuses it?\n\n${importReasons(item.import_reasons).join('\n')}\n\nIt replaces an existing file, even a better one.`)) return;
    marking = true;
    markNotice = markError = '';
    const result = await processDownloads({ ...snapshot.target, provider_revision: snapshot.provider_revision, receipt_ids: [item.receipt_id], import_anyway: anyway });
    if (result.ok) markNotice = `Import of ${item.download.name} queued again.`;
    else markError = `Import of ${item.download.name} was not confirmed as queued: ${result.error}`;
    marking = false;
    refresh++;
  }
  function defaults():QueueView{return {media:'',search:'',sort:'name',descending:false};}
  let view=$state<QueueView>(defaults()), search=$state('');
  const media=$derived(view.media);
  const term=$derived(view.search.toLowerCase());
  function applyView(next:QueueView) {
    page(0);
    view=next;
    search=next.search;
  }
  $effect(()=>{
    const query=search.trim();
    if(query===view.search)return;
    const timer=setTimeout(()=>applyView({...view,search:query}),200);
    return ()=>clearTimeout(timer);
  });
  const positions = new Map<string, number>();
  const domains: MediaDomain[] = ['tv', 'movies'];
  function page(next: number) { selected = []; paths = {}; positions.clear(); scopes = []; offset = next; }
  function move(key: string, next: number) { positions.set(key, next); refresh++; }

  $effect(() => {
    const start = offset, filters = view, query = term;
    refresh; providerVersion;
    let stopped = false, reading = false, timer: ReturnType<typeof setTimeout>;
    async function read() {
      if (reading || stopped || document.hidden) return;
      reading = busy = true;
      const clients = await listQueueClients(start, filters.media||undefined);
      if (stopped) return;
      if (!clients.ok) {
        error = clients.error;
        scopes = [];
      } else {
        const result = clients.data;
        if (start && !result.items.length) { page(0); return; }
        total = result.total; limit = result.limit; error = '';
        // The client page is capped at four, each with at most two independent scopes.
        const observations = await Promise.all(result.items.flatMap(client => domains
          .filter(domain => (!filters.media || domain===filters.media) && client.settings[domain])
          .map(async (domain): Promise<Scope> => {
            const key = `${client.id}:${client.revision}:${domain}`;
            const scope = { domain, key, name: client.name, media: domain === 'tv' ? 'TV' : 'Movies',
              target: { provider_id: client.id, media_type: domain }, provider_revision: client.revision };
            // Matching a client name includes all of its observations. Other terms
            // filter the complete native snapshot before paging and receipt lookup.
            const response = await getQueueSnapshot(scope.target, positions.get(key), {
              q:client.name.toLowerCase().includes(query)?undefined:filters.search,
              sort:filters.sort,descending:filters.descending
            });
            if (!response.ok) return response.code === 'queue_snapshot_unavailable' ? scope : { ...scope, error: response.error };
            const snapshot = response.data;
            if (snapshot.provider_revision !== client.revision || snapshot.target.provider_id !== client.id || snapshot.target.media_type !== domain)
              return { ...scope, error: 'The client or scope changed. Refresh downloads for the current settings.' };
            return { ...scope, snapshot };
          })));
        if (stopped) return;
        // Only a live effect can change the position shared with future polls.
        for (const { key, snapshot } of observations) {
          if (snapshot?.offset && !snapshot.items.length) positions.delete(key);
        }
        const visible = new Set(observations.flatMap(({snapshot}) => snapshot?.items.map(row => keyFor(snapshot,row)) ?? []));
        selected = selected.filter(id => visible.has(id));
        for (const id of Object.keys(paths)) if (!visible.has(id)) delete paths[id];
        scopes = observations;
      }
      reading = busy = false;
      if (!document.hidden) timer = setTimeout(read, 5000);
    }
    function visibility() { clearTimeout(timer); if (!document.hidden) void read(); }
    document.addEventListener('visibilitychange', visibility);
    void read();
    return () => { stopped = true; clearTimeout(timer); document.removeEventListener('visibilitychange', visibility); };
  });
</script>

<section aria-labelledby="queue-title" aria-busy={busy}>
  <header><h2 id="queue-title">Client downloads</h2><div class="queue-header-actions"><button type="button" disabled={disabled || marking} onclick={() => { interactiveImport = { domain: media || 'tv', title: tr('Interactive Import') }; }}>{tr("Interactive Import")}</button><button disabled={busy} onclick={() => refresh++}>Reload client downloads</button></div></header>
  {#if marking}<p role="status">{tr("Sending the request…")}</p>{/if}
  {#if markError}<p role="alert">{markError}</p>{/if}
  {#if markNotice}<p role="status">{markNotice}</p>{/if}
  {#each scans as scan (scan.href)}<a href={scan.href}>Review scan for {scan.name}</a>{/each}
  <div role="search" aria-label={tr("Queue filters")}>
    <label>{tr("Queue media")}<select value={media} onchange={event=>applyView({...view,media:event.currentTarget.value as QueueView['media'],search:search.trim()})}>
      <option value="">{tr("TV and movies")}</option><option value="tv">{tr("TV")}</option><option value="movies">{tr("Movies")}</option>
    </select></label>
    <label>{tr("Search client downloads")}<input type="search" maxlength="120" bind:value={search} /></label>
    <label>{tr("Sort downloads by")}<select value={view.sort} onchange={event=>applyView({...view,sort:event.currentTarget.value as QueueView['sort'],search:search.trim()})}>
      <option value="name">{tr("Name")}</option><option value="progress">{tr("Progress")}</option><option value="status">{tr("Client status")}</option>
    </select></label>
    <label>{tr("Download order")}<select value={view.descending?'desc':'asc'} onchange={event=>applyView({...view,descending:event.currentTarget.value==='desc',search:search.trim()})}>
      <option value="asc">{tr("Ascending")}</option><option value="desc">{tr("Descending")}</option>
    </select></label>
    <button onclick={()=>applyView(defaults())}>Clear queue filters</button>
  </div>
  <SavedViews label="Queue" scope={`queue.${media||'all'}`} disabled={disabled||marking}
    current={()=>({...view,search})} decode={raw=>savedQueueView(raw,media)} apply={applyView} reset={()=>applyView(defaults())}/>
  {#if error}<p role="alert">{tr("Cannot read enabled clients:")} {tr(error)}</p>
  {:else if !scopes.length}
    {#if busy}<p role="status">{tr("Reading client downloads…")}</p>
    {:else}<p>{tr("No enabled download clients.")} <a href={hashFor('download-clients')}>{tr("Configure a client")}</a></p>{/if}
  {:else}
    <p>{tr("Reload reads saved results. Refresh checks the client and can start enabled imports.\n      Actions depend on client support and transfer state. A download can be removed until its import starts, and again after it is imported or has failed.")}</p>
    {#each scopes as scope (scope.key)}
      {@const snapshot = scope.snapshot}
      {@const label = `${scope.name} · ${scope.media}`}
      <header class="scope">
        <h3>{label}{#if snapshot}<small>{tr("Observed")} {formatSeconds(snapshot.observed_at)}</small>{/if}</h3>
        <button type="button" disabled={disabled || busy || marking} aria-label={tr('Refresh {0} downloads for {1}', { 0: scope.media, 1: scope.name })}
          onclick={() => onrefresh(scope)}>{tr("Refresh")} {scope.media} {tr("downloads")}</button>
      </header>
      {#if schedules.some(s=>s.target.provider_id===scope.target.provider_id&&s.target.media_type===scope.domain&&!s.enabled&&s.error_code==='provider_changed')}
        <p role="alert">{label}: Automatic refresh stopped because the client settings changed. Review and save the refresh schedule to resume observation.</p>
      {/if}
      {#if scope.error}<p role="alert">{label} {tr("unavailable:")} {scope.error}</p>
      {:else if !snapshot}<p>{label}{tr(": no successful observation yet.")}</p>
      {:else}
        {@const warning = staleWarning(snapshot)}
        {#if warning}<p role="alert">{label} · {tr(warning)}</p>{/if}
        {#if snapshot.items.length}
          <p role="status">{tr("Showing")} {snapshot.offset+1}–{snapshot.offset+snapshot.items.length} of {snapshot.total} {term?'matching ':''}{tr("downloads.")}</p>
          {@const chosen = snapshot.items.filter(row => selected.includes(keyFor(snapshot,row)))}
          {#if chosen.length}
            <div role="group" aria-label={tr('Selected downloads for {0}', { 0: label })}>
              <strong>{chosen.length} selected</strong>
              <button disabled={disabled || busy || marking || !chosen.every(row => allowed(snapshot,row,'import') && (row.receipt_id || paths[keyFor(snapshot,row)]?.trim()))} onclick={() => batch(snapshot,chosen,'import')}>{tr("Import selected")}</button>
              <button disabled={disabled || busy || marking || !chosen.every(row => allowed(snapshot,row,'remove_keep'))} onclick={() => batch(snapshot,chosen,'remove_keep')}>{tr("Remove selected and keep files")}</button>
              <button class="destructive" disabled={disabled || busy || marking || !chosen.every(row => allowed(snapshot,row,'remove_delete'))} onclick={() => batch(snapshot,chosen,'remove_delete')}>{tr("Remove selected and delete files")}</button>
              {#if chosen.every(row => row.receipt_id && !row.failed && (!row.processing || row.processing === 'blocked' || row.processing === 'cancelled'))}
                <button disabled={disabled || busy || marking || !chosen.every(row => allowed(snapshot,row,'remove_keep'))} onclick={() => batch(snapshot,chosen,'remove_keep',true)}>{tr("Remove and blocklist selected (keep files)")}</button>
                <button class="destructive" disabled={disabled || busy || marking || !chosen.every(row => allowed(snapshot,row,'remove_delete'))} onclick={() => batch(snapshot,chosen,'remove_delete',true)}>{tr("Remove and blocklist selected (delete files)")}</button>
              {/if}
            </div>
          {/if}
          <table aria-label={label}>
            <thead><tr><th>{tr("Download")}</th><th>{tr("Client status")}</th><th>{tr("Library")}</th><th>{tr("Quality")}</th><th>{tr("Languages")}</th><th>{tr("Custom formats")}</th><th>{tr("Client actions")}</th></tr></thead>
            <tbody>{#each snapshot.items as item (item.download.hash)}
              {@const id = keyFor(snapshot,item)}
              <tr><th scope="row">
                <label><input type="checkbox" disabled={disabled || busy || marking || !(allowed(snapshot,item,'import') || allowed(snapshot,item,'remove_keep') || allowed(snapshot,item,'remove_delete'))}
                  value={id} checked={selected.includes(id)} onchange={event => selected = event.currentTarget.checked ? [...selected,id] : selected.filter(key => key !== id)} />{item.download.name}</label>
                <small>{scope.media} · {item.download.category}</small>
              </th>
                <td>{statusLabel(item.download)}{#if reason(item.download)}<small>{reason(item.download)}</small>{/if}<small><TransferProgress item={item.download} observedAt={snapshot.observed_at} /></small></td>
                <td>{#if item.receipt_id && item.association && item.download.domain === snapshot.target.media_type}
                  <a href={receiptHash(item.receipt_id)}>{targetLabel(item.association, item.association_name)} · {item.failed ? 'failed' : item.processing ?? 'observed'}</a>
                  {#if item.processing === 'blocked' && !item.failed}
                    {#if item.import_reasons.includes('downloaded_scan_incomplete')}
                      <a href={receiptHash(item.receipt_id)}>{tr("See its files and continue the import")}</a>
                    {:else}
                      <button type="button" disabled={disabled || busy || marking} aria-label={tr('Retry import of {0}', { 0: item.download.name })} onclick={() => retryImport(snapshot,item)}>{tr("Retry import")}</button>
                    {/if}
                    {#if refusedByProfile(item.import_reasons)}
                      <button type="button" disabled={disabled || busy || marking} aria-label={tr('Import {0} anyway', { 0: item.download.name })} onclick={() => retryImport(snapshot,item,true)}>{tr("Import anyway")}</button>
                    {/if}
                    <ul class="reasons" aria-label={tr('Why {0} is blocked', { 0: item.download.name })}>{#each importReasons(item.import_reasons) as text (text)}<li>{text}</li>{/each}</ul>
                  {/if}
                  {#if item.failed}
                    <small>{tr("This failed download no longer holds its target.")} <a href={hashFor('download-clients')}>{tr("Failure settings")}</a></small>
                  {/if}
                  {#if item.can_replace}
                    <button type="button" disabled={disabled || busy || marking} aria-label={tr('Search for a replacement for {0}', { 0: item.download.name })} onclick={() => replace(snapshot,item)}>{tr("Search for replacement")}</button>
                  {/if}
                  {#if item.can_mark_failed}
                    <button type="button" disabled={disabled || busy || marking} onclick={() => mark(snapshot,item)}>{tr("Mark failed")}</button>
                  {/if}
                {:else}Unassociated{/if}</td>
                <QueueFacts domain={scope.domain} title={item.download.name} columns />
                <td>
                  {#if allowed(snapshot,item,'import') && item.processing !== 'blocked'}
                    {#if !item.receipt_id}
                      <label>{tr("Local file or folder for")} {item.download.name}<input disabled={marking} bind:value={paths[id]} placeholder="/downloads/…" /></label>
                      <PathPicker path={paths[id] ?? ''} label={tr('Browse local path for {0}', { 0: item.download.name })} files allowFolder disabled={disabled || busy || marking} choose={value => { paths[id] = value; }} />
                    {/if}
                    <button disabled={disabled || busy || marking || (!item.receipt_id && !paths[id]?.trim())} onclick={() => batch(snapshot,[item],'import')}>{tr("Import")}</button>
                  {/if}
                  {#if item.download.completed && !item.failed}
                    <button type="button" disabled={disabled || busy || marking} aria-label={tr('Interactive Import for {0}', { 0: item.download.name })} onclick={() => { interactiveImport = { domain: scope.domain, folder: paths[id]?.trim() || '', downloadId: item.receipt_id, title: `${tr('Interactive Import')} · ${item.download.name}` }; }}>{tr("Interactive Import")}</button>
                  {/if}
                  {@render clientControls(snapshot, item, scope.name, busy || marking)}
                </td>
              </tr>
            {/each}</tbody>
          </table>
        {:else if term && !snapshot.total}<p>{tr("No matching downloads for this client.")}</p>
        {:else}<p>{snapshot.total ? tr('Queue changed. Returning to the first page…') : tr('No downloads observed.')}</p>{/if}
        {#if snapshot.total > snapshot.limit || snapshot.offset}
          <div role="group" aria-label={label}>
            <button disabled={busy || !snapshot.offset} onclick={() => move(scope.key, Math.max(0, snapshot.offset - snapshot.limit))}>{tr("Previous observations")}</button>
            <button disabled={busy || snapshot.offset + snapshot.limit >= snapshot.total} onclick={() => move(scope.key, snapshot.offset + snapshot.limit)}>{tr("Next observations")}</button>
          </div>
        {/if}
      {/if}
    {/each}
  {/if}
  {#if !error && total > limit}
    <footer><button disabled={busy || offset === 0} onclick={() => page(Math.max(0, offset - limit))}>{tr("Previous queue clients")}</button>
      <span>{tr("Clients")} {offset + 1}–{Math.min(total, offset + limit)} of {total}</span>
      <button disabled={busy || offset + limit >= total} onclick={() => page(offset + limit)}>{tr("Next queue clients")}</button></footer>
  {/if}
  {#if !media || media === 'tv'}<PendingReleases domain="tv" {term} />{/if}
  {#if !media || media === 'movies'}<PendingReleases domain="movies" {term} />{/if}
  {#if interactiveImport}
    <InteractiveImportModal
      domain={interactiveImport.domain}
      allowDomainSwitch={!interactiveImport.downloadId}
      initialFolder={interactiveImport.folder ?? ''}
      downloadId={interactiveImport.downloadId ?? null}
      title={interactiveImport.title ?? ''}
      onclose={() => { interactiveImport = null; }}
      oncomplete={() => { refresh++; }}
    />
  {/if}
</section>

<style>
  section{background:white;border:1px solid #cbd5de;padding:clamp(.8rem,2vw,1.25rem);margin:1rem 0;overflow-wrap:anywhere}
  header,footer,div{display:flex;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:.6rem}footer,div{margin-top:1rem}
  h2{margin:0}.scope{margin:1.25rem 0 .35rem}h3{margin:0;font-size:1rem}small{display:block;color:var(--muted, #485f72);font-weight:400}
  label{min-width:0;max-width:100%}input,select{min-width:0;width:100%}
  table{border-collapse:collapse;width:100%;table-layout:fixed;text-align:left}th,td{padding:.65rem .4rem;border-bottom:1px solid #dce3e9;vertical-align:top}th:first-child{width:20%}th:last-child{width:23%}
  input[type=checkbox]{width:auto;margin-right:.45rem}
  .reasons{margin:.35rem 0 0;padding-left:1.1rem;font-size:.875rem}
  a{color:var(--link, #194a8e);text-underline-offset:.15em}[role=alert]{color:var(--danger, #86232e)}
  @media(max-width:960px){
    table{font-size:.9rem}
    tr{display:grid;grid-template-columns:36% 32% 32%}
    th:first-child,th:last-child{width:auto}
    th,td{padding:.55rem .2rem}
    tbody th,td:not(:last-child){border:0}
    td:last-child{grid-column:1/-1;padding-top:0}
    thead th:nth-child(n+4){position:absolute;clip-path:inset(50%);width:1px;height:1px;padding:0}
  }
</style>
