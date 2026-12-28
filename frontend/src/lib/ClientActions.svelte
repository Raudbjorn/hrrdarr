<script module lang="ts">
  import type { ClientControlAction } from './api.generated';

  const labels: Record<ClientControlAction, string> = {
    pause: 'Pause', resume: 'Resume', mark_imported: 'Mark imported',
    remove_keep: 'Remove and keep files', remove_delete: 'Remove and delete files'
  };
  const effects: Record<ClientControlAction, string> = {
    pause: 'Pause this transfer in the download client.',
    resume: 'Resume this transfer in the download client.',
    mark_imported: 'Apply the configured post-import changes in the client. This can change the label or move the files.',
    remove_keep: 'Remove this job from the download client but keep its files.',
    remove_delete: 'Remove this job and permanently delete its files on the download client. This can affect other jobs using those files. This cannot be undone.'
  };
</script>

<script lang="ts">
  import type { ClientControlInput, ClientControlResult, QueueObservation, QueueSnapshot } from './api.generated';
  import { clientControlActions, validControlSource, type Result } from './api';
  import { targetLabel } from './target-label';

  let { snapshot, item, client, disabled, attempt, oncontrol }: {
    snapshot: QueueSnapshot;
    item: QueueObservation;
    client: string;
    disabled: boolean;
    attempt: Result<ClientControlResult> | null | undefined;
    oncontrol: (receipt: string, input: ClientControlInput) => void;
  } = $props();

  const owned = $derived(item.receipt_id && item.download.domain === snapshot.target.media_type &&
    item.association?.media_type === (snapshot.target.media_type === 'tv' ? 'episode' : 'movie'));
  const valid = $derived(validControlSource(item.receipt_id, snapshot));
  const actions = $derived(Array.isArray(item.client_actions)
    ? clientControlActions.filter(action => item.client_actions.includes(action)) : []);
  // The previous command's result can remain visible until the worker records this request.
  const last = $derived(attempt?.ok && (actions.length || item.last_control?.action !== attempt.data.action)
    ? attempt.data : item.last_control);
  const pending = $derived(last?.status === 'pending');

  function submit(action: ClientControlAction) {
    const { target, command_id, provider_revision } = snapshot;
    const { receipt_id, association, download } = item;
    if (disabled || attempt !== undefined || pending || !owned || !valid || !actions.includes(action)
        || !receipt_id || !association || !command_id) return;
    const identity = `${client} · ${targetLabel(association, item.association_name)}\n${download.name}`;
    if (!window.confirm(`${labels[action]}? ${effects[action]}\n\n${identity}`)) return;
    oncontrol(receipt_id, { target, provider_revision, command_id, action });
  }
</script>

{#if !owned}
  <small>Controls require a matching library receipt.</small>
{:else if attempt === null}
  <span role="status">Sending client request…</span>
{:else}
  {#if attempt && !attempt.ok}
    <span role="alert">{attempt.error}
      {#if !attempt.status || attempt.status >= 500}The request may have taken effect. Check the client before acting again.{/if}
    </span>
  {/if}
  {#if last}
    <span role={last.status === 'unknown' || last.status === 'rejected' ? 'alert' : 'status'}>
      {labels[last.action]}: {last.status}.
      {#if last.status === 'unknown'}Check the client before acting again.{/if}
    </span>
  {/if}
  {#if !valid}
    <small>Refresh downloads to replace the missing or invalid observation.</small>
  {:else if pending}
    <small>Waiting for the client. The queue checks for results automatically.</small>
  {:else if attempt !== undefined || (last && !actions.length)}
    <small>Refresh downloads before another action.</small>
  {:else if !actions.length}
    {#if item.download.completed && item.processing !== 'imported'}
      <small>Removal is unavailable until the import or failure is confirmed.</small>
    {:else}
      <small>This client has no available actions for the current download state.</small>
    {/if}
  {:else}
    <div class="actions" role="group" aria-label={`Client actions for ${item.download.name}`}>
      {#each actions as action (action)}
        <button type="button" {disabled} class:destructive={action === 'remove_delete'}
          onclick={() => submit(action)}>{labels[action]}</button>
      {/each}
    </div>
    {#if actions.includes('remove_keep') && !actions.includes('remove_delete')}
      <small>The client does not support deleting files for this job.</small>
    {:else if actions.includes('remove_delete') && !actions.includes('remove_keep')}
      <small>The client cannot remove this job without deleting its files.</small>
    {/if}
  {/if}
{/if}

<style>
  small,span{display:block;max-width:42ch;overflow-wrap:anywhere}
  small{color:var(--muted, #485f72);font-size:.875rem}
  [role="alert"],.destructive{color:var(--danger, #86232e)}
  .destructive{border-color:#a12637}
  .actions{gap:.45rem}
  span + .actions{margin-top:.45rem}
  button{max-width:100%;overflow-wrap:anywhere}
</style>
