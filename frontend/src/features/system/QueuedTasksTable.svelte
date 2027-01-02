<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import { formatSeconds } from '../../lib/instant';
  import type { Command, CommandStatus, MediaDomain, SystemTask, SystemTaskRun } from '../../lib/api.generated';

  const tr = useTranslation();

  export type QueuedTaskRow = {
    id: string;
    name: string;
    source: 'task' | 'command';
    taskKey?: string;
    scope: MediaDomain | 'system';
    status: CommandStatus;
    priority: string;
    progress: number | null;
    startedAt: number | null;
    completedAt: number | null;
    detail: string;
    cancellable: boolean;
    task?: SystemTask;
    run?: SystemTaskRun;
  };

  let {
    tasks = [],
    commands = [],
    commandsError = '',
    trackedKey = '',
    trackedRun = undefined,
    canManage = false,
    busy = false,
    onselecttask = (_key: string) => {},
    oncancelrun = (_task: SystemTask, _run: SystemTaskRun) => {},
    oncancelcommand = (_id: string) => {},
  }: {
    tasks?: SystemTask[];
    commands?: Command[];
    commandsError?: string;
    trackedKey?: string;
    trackedRun?: SystemTaskRun;
    canManage?: boolean;
    busy?: boolean;
    onselecttask?: (key: string) => void;
    oncancelrun?: (task: SystemTask, run: SystemTaskRun) => void;
    oncancelcommand?: (id: string) => void;
  } = $props();

  let statusFilter = $state<'all' | 'active' | 'completed'>('all');

  const isActive = (status: CommandStatus) =>
    status === 'queued' || status === 'running' || status === 'retry_wait';

  const rows = $derived.by<QueuedTaskRow[]>(() => {
    const seen = new Set<string>();
    const items: QueuedTaskRow[] = [];

    // Insert the live-polled tracked run first so fresh progress/status always wins over stale schedule snapshots.
    if (trackedKey && trackedRun) {
      const matched = tasks.find((t) => t.key === trackedKey);
      seen.add(trackedRun.id);
      items.push({
        id: trackedRun.id,
        name: matched?.name ?? trackedKey,
        source: 'task',
        taskKey: trackedKey,
        scope: matched?.media_type ?? 'system',
        status: trackedRun.status,
        priority: trackedRun.priority,
        progress: trackedRun.progress,
        startedAt: trackedRun.started_at,
        completedAt: trackedRun.completed_at,
        detail: trackedRun.detail,
        cancellable: trackedRun.cancellable && trackedRun.completed_at === null,
        task: matched,
        run: trackedRun,
      });
    }

    for (const task of tasks) {
      if (!task.command || seen.has(task.command.id)) continue;
      seen.add(task.command.id);
      items.push({
        id: task.command.id,
        name: task.name,
        source: 'task',
        taskKey: task.key,
        scope: task.media_type ?? 'system',
        status: task.command.status,
        priority: task.command.priority,
        progress: task.command.progress,
        startedAt: task.command.started_at,
        completedAt: task.command.completed_at,
        detail: task.command.detail,
        cancellable: task.command.cancellable && task.command.completed_at === null,
        task,
        run: task.command,
      });
    }

    for (const cmd of commands) {
      if (seen.has(cmd.id)) continue;
      seen.add(cmd.id);
      items.push({
        id: cmd.id,
        name: cmd.provider_name ? `Refresh downloads (${cmd.provider_name})` : 'Refresh downloads',
        source: 'command',
        scope: cmd.target.media_type,
        status: cmd.status,
        priority: cmd.priority,
        progress: null,
        startedAt: cmd.started_at ?? cmd.created_at,
        completedAt: cmd.completed_at,
        detail: cmd.error_code
          ? `Error: ${cmd.error_code}`
          : cmd.status === 'succeeded'
            ? `${cmd.items_observed} items observed`
            : `Attempts: ${cmd.attempts}`,
        cancellable: isActive(cmd.status),
      });
    }

    items.sort((a, b) => {
      const aActive = isActive(a.status) ? 0 : 1;
      const bActive = isActive(b.status) ? 0 : 1;
      if (aActive !== bActive) return aActive - bActive;
      return (b.startedAt ?? 0) - (a.startedAt ?? 0);
    });

    return items;
  });

  const filteredRows = $derived(
    rows.filter((row) => {
      if (statusFilter === 'active') return isActive(row.status);
      if (statusFilter === 'completed') return !isActive(row.status);
      return true;
    }),
  );

  const activeCount = $derived(rows.filter((r) => isActive(r.status)).length);

  function formatDuration(started: number | null, completed: number | null): string {
    if (started === null) return tr('Queued');
    if (completed === null) return tr('In progress');
    const elapsed = Math.max(0, completed - started);
    if (elapsed < 60) return `${elapsed}s`;
    const mins = Math.floor(elapsed / 60);
    const secs = elapsed % 60;
    return `${mins}m ${secs}s`;
  }

  function statusLabel(status: CommandStatus): string {
    switch (status) {
      case 'queued': return tr('Queued');
      case 'running': return tr('Running');
      case 'retry_wait': return tr('Retry wait');
      case 'succeeded': return tr('Completed');
      case 'failed': return tr('Failed');
      case 'cancelled': return tr('Cancelled');
    }
  }

  function scopeLabel(scope: MediaDomain | 'system'): string {
    return scope === 'tv' ? tr('TV') : scope === 'movies' ? tr('Movies') : tr('System');
  }
</script>

<section class="queued-tasks" aria-labelledby="queued-tasks-heading">
  <div class="queue-header">
    <div>
      <h2 id="queued-tasks-heading">{tr('Queued and recent commands')} ({rows.length})</h2>
      <p class="muted">
        {activeCount > 0
          ? tr('{0} active command(s) currently running or waiting.', { 0: activeCount })
          : tr('No commands are actively running right now. Recent executions appear below.')}
      </p>
    </div>
    <div class="filter-tabs" role="group" aria-label={tr('Filter queued tasks')}>
      <button type="button" aria-pressed={statusFilter === 'all'} onclick={() => (statusFilter = 'all')}>
        {tr('All')} ({rows.length})
      </button>
      <button type="button" aria-pressed={statusFilter === 'active'} onclick={() => (statusFilter = 'active')}>
        {tr('Active')} ({activeCount})
      </button>
      <button type="button" aria-pressed={statusFilter === 'completed'} onclick={() => (statusFilter = 'completed')}>
        {tr('Completed')} ({rows.length - activeCount})
      </button>
    </div>
  </div>
  {#if commandsError}
    <p class="error" role="alert">{commandsError}</p>
  {/if}

  {#if filteredRows.length}
    <div class="table-wrap">
      <table aria-label={tr('Queued tasks')}>
        <thead>
          <tr>
            <th scope="col">{tr('Command')}</th>
            <th scope="col">{tr('Status')}</th>
            <th scope="col">{tr('Started')}</th>
            <th scope="col">{tr('Duration')}</th>
            <th scope="col">{tr('Details')}</th>
            <th scope="col">{tr('Actions')}</th>
          </tr>
        </thead>
        <tbody>
          {#each filteredRows as row (row.id)}
            <tr>
              <th scope="row">
                {#if row.taskKey}
                  <button
                    type="button"
                    class="link-btn"
                    disabled={busy}
                    onclick={() => onselecttask(row.taskKey!)}
                  >
                    {row.name}
                  </button>
                {:else}
                  <strong>{row.name}</strong>
                {/if}
                <small>{scopeLabel(row.scope)} · {row.priority}</small>
              </th>
              <td data-label={tr('Status')}>
                <span class="status-pill" data-status={row.status}>{statusLabel(row.status)}</span>
                {#if row.progress != null}
                  <div class="progress-wrap">
                    <progress aria-label={tr('{0} progress', { 0: row.name })} value={row.progress} max="100"></progress>
                    <span>{row.progress}%</span>
                  </div>
                {/if}
              </td>
              <td data-label={tr('Started')}>
                {row.startedAt === null ? tr('Pending') : formatSeconds(row.startedAt)}
              </td>
              <td data-label={tr('Duration')}>
                {formatDuration(row.startedAt, row.completedAt)}
              </td>
              <td data-label={tr('Details')}>{row.detail || tr('No details recorded')}</td>
              <td data-label={tr('Actions')}>
                {#if canManage && row.cancellable}
                  {#if row.source === 'task' && row.task && row.run}
                    <button
                      type="button"
                      disabled={busy}
                      aria-label={tr('Cancel queued task {0}', { 0: row.name })}
                      onclick={() => oncancelrun(row.task!, row.run!)}
                    >
                      {tr('Cancel')}
                    </button>
                  {:else if row.source === 'command'}
                    <button
                      type="button"
                      disabled={busy || !!commandsError}
                      aria-label={tr('Cancel queued command {0}', { 0: row.name })}
                      onclick={() => oncancelcommand(row.id)}
                    >
                      {tr('Cancel')}
                    </button>
                  {/if}
                {:else}
                  <span class="muted">—</span>
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else if !commandsError}
    <p>{tr('No commands match the selected filter.')}</p>
  {/if}
</section>

<style>
  .queued-tasks {
    max-width: 64rem;
    border-bottom: 1px solid var(--line, #cbd5de);
    padding-bottom: 1rem;
    margin-bottom: 1rem;
  }
  .queue-header {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    align-items: end;
    gap: 0.75rem;
    margin-bottom: 0.65rem;
  }
  .queue-header h2 {
    margin: 0 0 0.25rem;
  }
  .queue-header p {
    margin: 0;
  }
  .filter-tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 0.35rem;
  }
  .table-wrap {
    overflow-x: auto;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    text-align: left;
  }
  th,
  td {
    border-bottom: 1px solid var(--line, #cbd5de);
    padding: 0.55rem;
    overflow-wrap: anywhere;
    vertical-align: top;
  }
  small {
    display: block;
    color: var(--muted, #485f72);
    margin-top: 0.2rem;
  }
  .muted {
    color: var(--muted, #485f72);
  }
  .link-btn {
    text-align: left;
  }
  .status-pill {
    display: inline-block;
    padding: 0.12rem 0.5rem;
    border-radius: 999px;
    font-size: 0.82rem;
    font-weight: 600;
    border: 1px solid var(--line, #98a9b8);
  }
  .status-pill[data-status='failed'] {
    border-color: var(--danger, #a12637);
    color: var(--danger, #a12637);
  }
  .status-pill[data-status='succeeded'] {
    border-color: var(--success, #166534);
    color: var(--success, #166534);
  }
  .status-pill[data-status='running'],
  .status-pill[data-status='queued'] {
    border-color: var(--link, #245ba8);
    color: var(--link, #245ba8);
  }
  .progress-wrap {
    display: flex;
    align-items: center;
    gap: 0.35rem;
    margin-top: 0.3rem;
    font-size: 0.82rem;
    font-variant-numeric: tabular-nums;
  }
  .progress-wrap progress {
    width: 5.5rem;
  }
  @media (max-width: 58rem) {
    table,
    tbody,
    tr,
    th,
    td {
      display: block;
    }
    thead {
      position: absolute;
      clip-path: inset(50%);
      width: 1px;
      overflow: hidden;
    }
    th,
    td {
      border: 0;
      padding: 0.25rem 0;
    }
    tr {
      padding-block: 0.6rem;
      border-top: 1px solid var(--line, #cbd5de);
    }
    td {
      display: grid;
      grid-template-columns: 6rem 1fr;
    }
    td::before {
      content: attr(data-label);
      font-weight: 600;
    }
  }
</style>
