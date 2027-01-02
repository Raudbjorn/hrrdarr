<script lang="ts">
  import { refreshOn } from './realtime';
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { formatSeconds } from './instant';
  import { onMount, tick } from 'svelte';
  import {
    cancelCommand, cancelSystemTask, canManageProcess, getSystemTask, getSystemTaskRun,
    listCommands, listSystemTasks, runSystemTask, validTaskKey, validUuid,
  } from './api';
  import { describeTaskFailure } from './import-list-draft';
  import { hashFor } from './routes';
  import QueuedTasksTable from '../features/system/QueuedTasksTable.svelte';
  import type { ApiPage, Command, SystemTask, SystemTaskRun } from './api.generated';

  const tr = useTranslation();

  const storageKey = 'hrrdarr.system-task';
  const pollMs = 2000, reconnectMs = 4000, pollLimitMs = 5 * 60_000;
  let page = $state<ApiPage<SystemTask>>();
  let recentCommands = $state<Command[]>([]);
  let commandsError = $state('');
  let commandsLoaded = $state(false);
  let task = $state<SystemTask>();
  let selected = $state('');
  let busy = $state(false);
  let error = $state('');
  let notice = $state('');
  let storageWarning = $state(false);
  let tracked = $state('');
  let commandId = $state('');
  let command = $state<SystemTaskRun>();
  let commandError = $state('');
  let heading = $state<HTMLHeadingElement>();
  let mounted = false, deadline = 0;
  let timer: number | undefined;

  const stamp = (seconds: number | null) => seconds === null ? 'Unknown' : formatSeconds(seconds);
  const scope = (row: SystemTask) => row.media_type === 'tv' ? 'TV' : row.media_type === 'movies' ? 'Movies' : 'System';
  function interval(seconds: number) {
    if (!seconds) return 'Manual only';
    for (const [size, unit] of [[86400, 'day'], [3600, 'hour'], [60, 'minute'], [1, 'second']] as const) {
      if (seconds % size === 0) return (seconds / size) + ' ' + unit + (seconds === size ? '' : 's');
    }
  }
  function confirmation(row: SystemTask) {
    let effect = '';
    if (row.key.startsWith('recycle-')) effect = ' This permanently removes eligible files from the recycle bin.';
    if (row.key.startsWith('rss-')) effect = ' This may grab releases and start downloads.';
    if (row.key === 'lists' || row.key.startsWith('list-')) effect = ' This may add titles, apply list policies, search for releases and start downloads.';
    if (row.key === 'collections') effect = ' This may add movies, search for releases and start downloads.';
    if (row.key.startsWith('downloads-')) effect = ' This may import completed downloads into your library.';
    if (row.key === 'backup') effect = ' Older backups may be removed under the retention policy.';
    return 'Run ' + row.name + ' (' + row.key + ') now?' + effect;
  }

  // Only persist identifiers. A lost POST acknowledgement leaves the key
  // without an ID. A later scheduled run must never stand in for that reply.
  function track(key: string, run?: SystemTaskRun) {
    tracked = key;
    commandId = run?.id ?? '';
    command = run;
    commandError = '';
    try {
      if (key) sessionStorage.setItem(storageKey, key + '/' + commandId);
      else sessionStorage.removeItem(storageKey);
      storageWarning = false;
    } catch { storageWarning = true; }
  }

  function schedule() {
    if (!commandId || (command && command.completed_at !== null)) return;
    if (Date.now() >= deadline) {
      commandError = 'Automatic checks paused. Refresh tasks to check this command again.';
      return;
    }
    timer = window.setTimeout(() => void refresh(true), commandError ? reconnectMs : pollMs);
  }

  async function refresh(poll = false, offset = page?.offset ?? 0, background = false) {
    if (busy) return;
    window.clearTimeout(timer);
    busy = true;
    if (!poll && !background) deadline = Date.now() + pollLimitMs;
    if (commandId) {
      const result = await getSystemTaskRun(tracked, commandId);
      if (!mounted) return;
      if (result.ok) {
        command = result.data;
        commandError = '';
      } else {
        commandError = result.status === 404 ? 'Command unavailable. Its result could not be verified.'
          : 'Reconnecting to check this command. The previous status may be stale.';
      }
    }
    if (!poll || (command && command.completed_at !== null)) {
      const [list, detail, cmds] = await Promise.all([
        listSystemTasks(offset),
        selected ? getSystemTask(selected) : null,
        listCommands({ limit: 25 }),
      ]);
      if (!mounted) return;
      error = list.ok ? '' : 'Could not load schedules. ' + list.error + (page ? ' Previous schedules may be stale.' : '');
      if (list.ok) page = list.data;
      if (cmds.ok) {
        recentCommands = cmds.data.items;
        commandsError = '';
        commandsLoaded = true;
      } else {
        commandsError = 'Could not load queued commands. ' + cmds.error + (commandsLoaded ? ' Displayed commands may be stale.' : '');
      }
      task = detail?.ok ? detail.data : undefined;
      if (detail && !detail.ok) error += ' Could not load task details. ' + detail.error;
    }
    busy = false;
    schedule();
  }

  async function select(key: string) {
    selected = key;
    task = undefined;
    notice = '';
    await refresh();
    await tick();
    if (mounted) heading?.focus();
  }

  async function confirmWrite(question: string) {
    // Reserve the reader/writer slot while the dialog is open, including during a poll.
    busy = true;
    window.clearTimeout(timer);
    if (await confirmAction(question) && mounted && canManageProcess()) return true;
    busy = false;
    if (mounted) schedule();
    return false;
  }

  async function cancelQueuedCommand(id: string) {
    if (busy || !canManageProcess()) return;
    if (!await confirmWrite('Cancel queued command ' + id + '?')) return;
    notice = '';
    const result = await cancelCommand(id);
    if (!mounted) return;
    busy = false;
    if (!result.ok) notice = 'Could not cancel command. ' + result.error;
    await refresh();
  }

  async function submit(row: SystemTask, cancel?: SystemTaskRun) {
    if (busy || !canManageProcess() || (cancel ? !cancel.cancellable || cancel.completed_at !== null : !row.can_run)) return;
    const question = cancel ? 'Cancel ' + row.name + ' command ' + cancel.id + '? Work already completed will be kept.' : confirmation(row);
    if (!await confirmWrite(question)) return;
    notice = '';
    track(row.key, cancel);
    const result = await (cancel ? cancelSystemTask(row.key, cancel) : runSystemTask(row));
    if (result.ok) track(row.key, result.data);
    if (!mounted) return;
    busy = false;
    if (!result.ok) {
      if (result.status && result.status < 500) {
        notice = 'Request declined. ' + result.error;
        if (!cancel) track('');
      } else if (cancel) {
        notice = 'Cancellation was not acknowledged. Check the command result before retrying.';
      }
    }
    await refresh();
  }

  onMount(() => {
    mounted = true;
    try {
      const [key, id, extra] = sessionStorage.getItem(storageKey)?.split('/') ?? [];
      if (validTaskKey(key) && extra === undefined && (id === '' || validUuid(id))) {
        selected = tracked = key;
        commandId = id;
      }
    } catch { storageWarning = true; }
    const unsubscribe = refreshOn(['system/task', 'command'], () => refresh(false, page?.offset ?? 0, true), 30_000);
    void refresh();
    return () => { unsubscribe(); mounted = false; window.clearTimeout(timer); };
  });
</script>

{#snippet outcome(key: string, text: string | null)}
  {@const failure = describeTaskFailure(key, text)}
  {#if failure}{failure} <a href={hashFor('import-lists')}>{tr("Open import lists")}</a>{:else}{text ?? tr('No result recorded')}{/if}
{/snippet}

{#snippet result(key: string, run: SystemTaskRun)}
  <p role="status"><strong>{run.status}</strong> {@render outcome(key, run.detail)}</p>
  <dl>
    <dt>{tr("Command")}</dt><dd><code>{run.id}</code></dd>
    <dt>{tr("Priority")}</dt><dd>{run.priority}</dd>
    {#if run.progress != null}<dt>{tr("Progress")}</dt><dd><progress aria-label={tr("Command progress")} value={run.progress} max="100"></progress> {run.progress}%</dd>{/if}
    <dt>{tr("Started")}</dt><dd>{stamp(run.started_at)}</dd>
    <dt>{tr("Completed")}</dt><dd>{run.completed_at === null ? tr('Pending') : stamp(run.completed_at)}</dd>
  </dl>
{/snippet}

<h1>{tr("System tasks")}</h1>
<div class="actions">
  <button disabled={busy} onclick={() => refresh()}>{tr("Refresh tasks")}</button>
  {#if !canManageProcess()}<span>{tr("Running and cancelling tasks requires administrator sign-in.")}</span>{/if}
</div>
{#if busy && !page}<p role="status">{tr("Loading schedules…")}</p>{/if}
{#if error}<p class="error" role="alert">{tr(error)}</p>{/if}
{#if notice}<p class="error" role="alert">{tr(notice)}</p>{/if}
{#if storageWarning}<p role="alert">{tr("Tab storage unavailable. Save the command ID before leaving this page.")}</p>{/if}

{#if tracked}
  <section aria-label={tr("Tracked command")}>
    <h2>{tr("Tracked command ·")} {tracked}</h2>
    {#if !commandId}
      {#if busy}<p role="status">{tr("Waiting for acknowledgement…")}</p>
      {:else}<p role="alert">{tr("No command ID received. Check task details before retrying. The latest run may be unrelated.")}</p>{/if}
    {:else if command}
      {@render result(tracked, command)}
    {:else}
      <p>{tr("Checking command")} <code>{commandId}</code>…</p>
    {/if}
    {#if commandError}<p role="alert">{commandError}</p>{/if}
    <button disabled={busy} onclick={() => { window.clearTimeout(timer); track(''); }}>{tr("Stop tracking")}</button>
  </section>
{/if}

{#if selected}
  <section aria-label={tr("Task details")}>
    <h2 bind:this={heading} tabindex="-1">{task?.name ?? selected}</h2>
    {#if task}
      {@const row = task}
      {@const active = row.command?.id === commandId ? command : row.command}
      <dl>
        <dt>{tr("Task key")}</dt><dd><code>{row.key}</code></dd>
        <dt>{tr("Scope")}</dt><dd>{scope(row)}</dd>
        <dt>{tr("Interval")}</dt><dd>{interval(row.interval_seconds)}</dd>
        <dt>{tr("Last run")}</dt><dd>{stamp(row.last_run_at)}</dd>
        <dt>{tr("Next run")}</dt><dd>{stamp(row.next_run_at)}</dd>
        <dt>{tr("Last result")}</dt><dd>{@render outcome(row.key, row.result)}</dd>
      </dl>
      {#if row.command && row.command.id !== commandId}
        <h3>{tr("Latest command")}</h3>
        {@render result(row.key, row.command)}
      {/if}
      <div class="actions">
        {#if canManageProcess() && row.can_run}
          <button class="primary" disabled={busy} onclick={() => submit(row)}>{tr("Run now")}</button>
        {:else if !row.can_run}<span>{tr("Run now unavailable")}</span>{/if}
        {#if row.command && row.command.id !== commandId}
          <button disabled={busy} onclick={() => { track(row.key, row.command!); void refresh(); }}>{tr("Track command")}</button>
        {/if}
        {#if canManageProcess() && active?.cancellable && active.completed_at === null}
          <button disabled={busy || (active.id === commandId && !!commandError)} onclick={() => submit(row, active)}>{tr("Cancel run")}</button>
        {/if}
      </div>
    {:else if busy}<p role="status">{tr("Loading task details…")}</p>{/if}
  </section>
{/if}

{#if page}
  <QueuedTasksTable
    tasks={page.items}
    commands={recentCommands}
    {commandsError}
    trackedKey={tracked}
    trackedRun={command}
    canManage={canManageProcess()}
    {busy}
    onselecttask={(key) => void select(key)}
    oncancelrun={(row, run) => void submit(row, run)}
    oncancelcommand={(id) => void cancelQueuedCommand(id)}
  />
  <h2>{tr("Schedules (")}{page.total})</h2>
  {#if page.items.length}
    <p class="muted">{tr("Select a task for details and available actions.")}</p>
    <div class="schedules">
      <table aria-label={tr("Scheduled tasks")}>
        <thead><tr><th>{tr("Task")}</th><th>{tr("Interval")}</th><th>{tr("Last run")}</th><th>{tr("Next run")}</th><th>{tr("Result")}</th></tr></thead>
        <tbody>
          {#each page.items as row}
            <tr>
              <th scope="row">
                <button aria-pressed={selected === row.key} disabled={busy} onclick={() => select(row.key)}>{row.name}</button>
                <small>{scope(row)}</small>
              </th>
              <td data-label="Interval">{interval(row.interval_seconds)}</td>
              <td data-label="Last run">{stamp(row.last_run_at)}</td>
              <td data-label="Next run">{stamp(row.next_run_at)}</td>
              <td data-label="Result">{#if row.command?.completed_at === null}{row.command.status}{:else}{@render outcome(row.key, row.result)}{/if}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else}<p>{tr("No scheduled tasks on this page.")}</p>{/if}
  {#if page.offset || page.total > page.limit}
    <div class="actions">
      <button disabled={busy || !page.offset} onclick={() => refresh(false, Math.max(0, page!.offset - page!.limit))}>{tr("Previous tasks")}</button>
      <button disabled={busy || page.offset + page.limit >= page.total} onclick={() => refresh(false, page!.offset + page!.limit)}>{tr("Next tasks")}</button>
    </div>
  {/if}
{/if}

<style>
  section { max-width: 52rem; overflow-wrap: anywhere; border-bottom: 1px solid #cbd5de; padding-bottom: 1rem; }
  .schedules { overflow-x: auto; margin-bottom: 1rem; }
  table { width: 100%; border-collapse: collapse; text-align: left; }
  th, td { border-bottom: 1px solid #cbd5de; padding: .6rem; min-width: 8rem; overflow-wrap: anywhere; }
  th button { text-align: left; }
  small { display: block; margin-top: .25rem; }
  @media (max-width: 58rem) {
    table, tbody, tr, th, td { display: block; }
    thead { position: absolute; clip-path: inset(50%); width: 1px; overflow: hidden; }
    th, td { border: 0; padding: .25rem 0; }
    tr { padding-block: .6rem; border-top: 1px solid #cbd5de; }
    td { display: grid; grid-template-columns: 6rem 1fr; }
    td::before { content: attr(data-label); font-weight: 600; }
  }
</style>
