<script lang="ts">
  import { useTranslation } from './i18n';
  import { refreshProblem } from './queue-refresh';
  import { formatSeconds } from './instant';
  import { providerLabel } from './target-label';
  import SavedViews from './SavedViews.svelte';
  import type { ApiPage, Command, CommandStatus, RefreshSchedule } from './api.generated';

  const tr = useTranslation();

  let {
    commands,
    selectedCommand,
    mediaFilter = $bindable(''),
    statusFilter = $bindable(''),
    commandOffset = $bindable(0),
    confirmDelete = $bindable<'command' | 'schedule' | null>(null),
    reading = false,
    mutating = false,
    locked = false,
    onfilters,
    onread,
    oninspect,
    oncancel,
    ondelete,
  }: {
    commands: ApiPage<Command> | null;
    selectedCommand: Command | null;
    mediaFilter: string;
    statusFilter: string;
    commandOffset: number;
    confirmDelete: 'command' | 'schedule' | null;
    reading?: boolean;
    mutating?: boolean;
    locked?: boolean;
    onfilters: () => void | Promise<void>;
    onread: () => void | Promise<void>;
    oninspect: (command: Command) => void | Promise<void>;
    oncancel: () => void | Promise<void>;
    ondelete: () => void | Promise<void>;
  } = $props();

  const commandStatuses = ['queued', 'running', 'retry_wait', 'succeeded', 'failed', 'cancelled'] satisfies CommandStatus[];
  const commandTarget = (command: Command | RefreshSchedule) =>
    `${providerLabel(command.provider_name, 'client')} · ${command.target.media_type === 'tv' ? 'TV' : 'Movies'}`;
  const terminal = (command: Command) => ['succeeded', 'failed', 'cancelled'].includes(command.status);
  const date = (seconds: number | null) => (seconds === null ? 'Not recorded' : formatSeconds(seconds));

  function commandView(raw: unknown) {
    const value = raw as { media?: string; status?: string } | null;
    if (
      !value ||
      value.media !== mediaFilter ||
      typeof value.status !== 'string' ||
      (value.status !== '' && !commandStatuses.some(status => status === value.status))
    ) {
      return null;
    }
    return { media: mediaFilter, status: value.status };
  }

  function restoreCommandView(status: string) {
    statusFilter = status;
    void onfilters();
  }
</script>

<section class="surface" aria-labelledby="commands-heading">
  <h3 id="commands-heading">{tr('Commands')}</h3>
  <div class="controls">
    <label>
      {tr('Command media')}
      <select
        bind:value={mediaFilter}
        disabled={reading || locked}
        onchange={event => {
          mediaFilter = event.currentTarget.value;
          void onfilters();
        }}
      >
        <option value="">{tr('All media')}</option>
        <option value="tv">{tr('TV')}</option>
        <option value="movies">{tr('Movies')}</option>
      </select>
    </label>
    <label>
      {tr('Command status')}
      <select
        bind:value={statusFilter}
        disabled={reading || locked}
        onchange={event => {
          statusFilter = event.currentTarget.value;
          void onfilters();
        }}
      >
        <option value="">{tr('All statuses')}</option>
        {#each commandStatuses as status (status)}
          <option value={status}>{status}</option>
        {/each}
      </select>
    </label>
  </div>
  <SavedViews
    label="Command"
    scope={`commands.${mediaFilter || 'all'}`}
    disabled={reading || locked}
    current={() => ({ media: mediaFilter, status: statusFilter })}
    decode={commandView}
    apply={saved => restoreCommandView(saved.status)}
    reset={() => restoreCommandView('')}
  />
  {#if commands}
    <p>{commands.total} {tr('matching commands')}</p>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (The wide command table needs independent keyboard scrolling.) -->
    <div class="scroll" role="region" aria-label={tr('Refresh command history')} tabindex="0">
      <table>
        <thead>
          <tr>
            <th>{tr('Command')}</th>
            <th>{tr('Target')}</th>
            <th>{tr('State')}</th>
            <th>{tr('Attempts / error')}</th>
            <th>{tr('Created')}</th>
          </tr>
        </thead>
        <tbody>
          {#each commands.items as command (command.id)}
            <tr>
              <td>
                <button
                  type="button"
                  disabled={reading || mutating}
                  aria-label={tr('Inspect refresh of {0}, {1}', { 0: commandTarget(command), 1: date(command.created_at) })}
                  onclick={() => oninspect(command)}
                >
                  {tr('Inspect refresh')}
                </button>
                <small>{command.id}</small>
              </td>
              <td>{commandTarget(command)}<small>{command.target.provider_id}</small></td>
              <td>
                {command.status}
                {#if command.suppression_reason === 'download_client_backoff'}
                  <small>{tr('Automatic polling delayed until')} {date(command.suppression_until)}</small>
                {/if}
              </td>
              <td>
                {command.attempts} /
                {#if command.error_code}
                  {refreshProblem(command.error_code)}<small>{command.error_code}</small>
                {:else}
                  {tr('No recorded error')}
                {/if}
              </td>
              <td>{date(command.created_at)}</td>
            </tr>
          {:else}
            <tr><td colspan="5">{tr('No matching commands.')}</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
    {#if commands.total > commands.limit || commandOffset}
      <div class="actions">
        <button type="button" disabled={reading || mutating || commandOffset === 0} onclick={() => { commandOffset = Math.max(0, commandOffset - 25); void onread(); }}>{tr('Previous commands')}</button>
        <button type="button" disabled={reading || mutating || commandOffset + 25 >= commands.total} onclick={() => { commandOffset += 25; void onread(); }}>{tr('Next commands')}</button>
      </div>
    {/if}
  {/if}
  {#if selectedCommand}
    <section aria-label={tr('Command detail')}>
      <h4>{selectedCommand.name}: {selectedCommand.status}</h4>
      <dl>
        <dt>ID</dt><dd>{selectedCommand.id}</dd>
        <dt>{tr('Target')}</dt><dd>{commandTarget(selectedCommand)}<small>{selectedCommand.target.provider_id}</small></dd>
        <dt>{tr('Provider revision')}</dt><dd>{selectedCommand.provider_revision}</dd>
        <dt>{tr('Priority / attempts')}</dt><dd>{selectedCommand.priority} / {selectedCommand.attempts}</dd>
        <dt>{tr('Created')}</dt><dd>{date(selectedCommand.created_at)}</dd>
        <dt>{tr('Started')}</dt><dd>{date(selectedCommand.started_at)}</dd>
        <dt>{tr('Completed')}</dt><dd>{date(selectedCommand.completed_at)}</dd>
        <dt>{tr('Next attempt')}</dt><dd>{terminal(selectedCommand) ? tr('No further attempt') : date(selectedCommand.next_attempt_at)}</dd>
        <dt>{tr('Error')}</dt>
        <dd>{#if selectedCommand.error_code}{refreshProblem(selectedCommand.error_code)}<small>{selectedCommand.error_code}</small>{:else}{tr('No recorded error')}{/if}</dd>
        <dt>{tr('Admission')}</dt>
        <dd>{selectedCommand.origin === 'legacy_unknown' ? 'Admission source not recorded' : selectedCommand.origin}{selectedCommand.manual_bypass ? ' — manual refresh requested' : ''}</dd>
        <dt>{tr('Polling delay')}</dt>
        <dd>{selectedCommand.suppression_reason === 'download_client_backoff' ? `Automatic polling delayed until ${date(selectedCommand.suppression_until)}. A manual refresh or provider Test can recover the client. New sends remain available.` : tr('No active polling delay for this command.')}</dd>
        <dt>{tr('Items observed')}</dt>
        <dd>{selectedCommand.status === 'succeeded' ? selectedCommand.items_observed : tr('No successful result from this command')}</dd>
      </dl>
      {#if terminal(selectedCommand)}
        <button type="button" disabled={reading || locked} onclick={() => (confirmDelete = 'command')}>{tr('Delete command history')}</button>
      {:else}
        <button type="button" disabled={reading || locked} onclick={oncancel}>{tr('Cancel command')}</button>
        <p>{tr('Cancellation stops this refresh command, not client downloads.')}</p>
      {/if}
    </section>
  {/if}
  {#if confirmDelete === 'command'}
    <div class="confirmation">
      <p>{tr('Delete the history of this refresh')}{selectedCommand ? ` of ${commandTarget(selectedCommand)}` : ''}{tr('? Downloads and media remain intact.')}</p>
      <button type="button" disabled={reading || locked} onclick={ondelete}>{tr('Confirm delete history')}</button>
      <button type="button" onclick={() => (confirmDelete = null)}>{tr('Keep history')}</button>
    </div>
  {/if}
</section>

<style>
  .surface { background: var(--panel, white); border: 1px solid var(--line, #cbd5de); padding: 1.25rem; margin: 1rem 0; }
  .surface h3 { margin-top: 0; }
  .controls { display: flex; flex-wrap: wrap; gap: 1rem; margin-bottom: 1rem; }
  .controls label { min-width: 180px; flex: 1; }
  .scroll { overflow-x: auto; }
  table { width: 100%; border-collapse: collapse; text-align: left; }
  th, td { padding: .7rem; border-bottom: 1px solid var(--line, #dce3e9); vertical-align: top; }
  small { display: block; overflow-wrap: anywhere; color: var(--muted, #596b7b); }
  .confirmation { padding: 1rem; border-left: 3px solid var(--danger, #a12637); background: var(--danger-soft, #fff0f2); margin-top: 1rem; }
  :global(html[data-theme="dark"]) .confirmation { background: #3b1c22; }
  .actions { margin-top: 1rem; }
  .confirmation button { margin-right: .5rem; }
  @media (max-width: 700px) {
    .surface { padding: 1rem; }
    .controls { display: block; }
    .controls label { margin-bottom: .7rem; }
  }
</style>
