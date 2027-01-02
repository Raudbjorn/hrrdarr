<script module lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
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
  import { useTranslation } from './i18n';
  import type { ClientControlInput, ClientControlResult, QueueObservation, QueueSnapshot } from './api.generated';
  import { clientControlActions, removeExternal, validControlSource, type Result } from './api';
  import { targetLabel } from './target-label';
  import { confirmation } from './confirmation';

  const tr = useTranslation();

  let { snapshot, item, client, disabled, attempt, oncontrol, refused, ondismiss }: {
    snapshot: QueueSnapshot;
    item: QueueObservation;
    client: string;
    disabled: boolean;
    attempt: Result<ClientControlResult> | null | undefined;
    oncontrol: (receipt: string, input: ClientControlInput) => void;
    refused: string | undefined;
    ondismiss: () => void;
  } = $props();

  const owned = $derived(item.receipt_id && item.download.domain === snapshot.target.media_type &&
    item.association?.media_type === (snapshot.target.media_type === 'tv' ? 'episode' : 'movie'));
  const valid = $derived(validControlSource(item.receipt_id, snapshot));
  const actions = $derived(Array.isArray(item.client_actions)
    ? clientControlActions.filter(action => item.client_actions.includes(action)) : []);
  // The previous command's result can remain visible until the worker records this request.
  const last = $derived(attempt?.ok && (actions.length || item.last_control?.action !== attempt.data.action)
    ? attempt.data : item.last_control);
  // Work or a result that a removal does not end.
  const kept = $derived(!!item.processing && item.processing !== 'blocked' && item.processing !== 'cancelled');
  const pending = $derived(last?.status === 'pending');
  // Giving up a download that is not imported also decides what happens to its release.
  let removing = $state<ClientControlAction | null>(null), blocklist = $state(false), search = $state(false);
  const removes = (action: ClientControlAction) => action === 'remove_keep' || action === 'remove_delete';

  let external = $state(''), sending = $state(false);
  async function remove(action: ClientControlAction) {
    const {target, provider_revision, command_id} = snapshot;
    if (disabled || sending || !command_id || !removes(action) || !await confirmAction(`${effects[action]}\n\n${client} · ${item.download.name}`)) return;
    sending = true;
    const result = await removeExternal({target, provider_revision, command_id, action, hash:item.download.hash});
    external = result.ok ? 'Removal requested. Refresh downloads to check the client.' : result.error + ' Check the client before trying again.';
    sending = false;
  }

  async function submit(action: ClientControlAction) {
    const { target, command_id, provider_revision } = snapshot;
    const { receipt_id, association, download } = item;
    if (disabled || attempt !== undefined || pending || !owned || !valid || !actions.includes(action)
        || !receipt_id || !association || !command_id) return;
    if (removes(action) && !kept && removing !== action) {
      removing = action;
      blocklist = search = false;
      return;
    }
    if (removing) {
      removing = null;
      oncontrol(receipt_id, { target, provider_revision, command_id, action, blocklist, search });
      return;
    }
    const identity = `${client} · ${targetLabel(association, item.association_name)}\n${download.name}`;
    if (!await confirmAction(`${labels[action]}? ${effects[action]}\n\n${identity}`)) return;
    oncontrol(receipt_id, { target, provider_revision, command_id, action });
  }
</script>

{#if !owned}
  {#if !item.receipt_id && snapshot.command_id && item.download.domain === snapshot.target.media_type}
    {#if item.last_control}<small role="status">{labels[item.last_control.action]}: {item.last_control.status}</small>{/if}
    {#each actions.filter(removes) as action (action)}
      <button type="button" disabled={disabled || sending} class:destructive={action === 'remove_delete'} onclick={() => remove(action)}>{labels[action]}</button>
    {/each}
    {#if external}<small role="status">{external}</small>{/if}
    {#if !actions.length && !item.last_control}<small>{tr("No client controls available.")}</small>{/if}
  {:else}<small>{tr("Refresh downloads to check ownership.")}</small>{/if}
{:else if attempt === null}
  <span role="status">{tr("Sending client request…")}</span>
{:else}
  {#if refused}
    <span role="alert">{refused} <button type="button" onclick={ondismiss}>{tr("Dismiss")}</button></span>
  {:else if attempt && !attempt.ok && (!attempt.status || attempt.status >= 500)}
    <!-- The client may have acted. A refusal is shown above until it is dismissed. -->
    <span role="alert">{attempt.error} {tr("The request may have taken effect. Check the client before acting again.")}</span>
  {/if}
  {#if last}
    <span role={last.status === 'unknown' || last.status === 'rejected' ? 'alert' : 'status'}>
      {labels[last.action]}: {last.status}.
      {#if last.status === 'unknown'}{tr("Check the client before acting again.")}{/if}
    </span>
  {/if}
  {#if !valid}
    <small>{tr("Refresh downloads to replace the missing or invalid observation.")}</small>
  {:else if pending}
    <small>{tr("Waiting for the client. The queue checks for results automatically.")}</small>
  {:else if attempt !== undefined || (last && !actions.length)}
    <small>Refresh downloads before another action.</small>
  {:else if !actions.length}
    {#if item.processing && item.processing !== 'imported'}
      <small>{tr("Removal is unavailable while the import is in progress.")}</small>
    {:else}
      <small>{tr("This client has no available actions for the current download state.")}</small>
    {/if}
  {:else}
    <div class="actions" role="group" aria-label={tr('Client actions for {0}', { 0: item.download.name })}>
      {#each actions as action (action)}
        <button type="button" disabled={disabled || removing !== null} class:destructive={action === 'remove_delete'}
          onclick={() => submit(action)}>{labels[action]}</button>
      {/each}
    </div>
    {#if removing}
      <section class="removal" aria-label={tr('Remove {0}', { 0: item.download.name })} {@attach confirmation(() => { removing = null; })}>
        <p>{effects[removing]} hrrdarr stops waiting for it, so {targetLabel(item.association!, item.association_name)} {tr("can be downloaded again.")}</p>
        <label><input type="checkbox" bind:checked={blocklist} /> {tr("Block this release, so searches skip it")}</label>
        <label><input type="checkbox" bind:checked={search} /> {tr("Search for another release now")}</label>
        <div class="actions">
          <button type="button" {disabled} class="destructive" onclick={() => submit(removing!)}>{labels[removing]}</button>
          <button type="button" onclick={() => { removing = null; }}>{tr("Cancel removal")}</button>
        </div>
      </section>
    {/if}
    {#if actions.includes('remove_keep') && !actions.includes('remove_delete')}
      <small>{tr("The client does not support deleting files for this job.")}</small>
    {:else if actions.includes('remove_delete') && !actions.includes('remove_keep')}
      <small>{tr("The client cannot remove this job without deleting its files.")}</small>
    {/if}
  {/if}
{/if}

<style>
  small,span{display:block;max-width:42ch;overflow-wrap:anywhere}
  small{color:var(--muted, #485f72);font-size:.875rem}
  [role="alert"],.destructive{color:var(--danger, #86232e)}
  .destructive{border-color:#a12637}
  .removal{margin-top:.6rem;padding:.75rem;border-left:3px solid #a12637;max-width:42ch}
  .removal label{display:flex;gap:.5rem;align-items:start;margin:.4rem 0}
  .removal input{width:auto}
  .actions{gap:.45rem}
  span + .actions{margin-top:.45rem}
  button{max-width:100%;overflow-wrap:anywhere}
</style>
