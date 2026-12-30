<script lang="ts">
  import type { CollectionPatch, QualityProfileSummary, RootFolder } from './api.generated';
  import { AVAILABILITIES, AVAILABILITY_LABELS, bulkPolicyPatch } from './collections-view';
  import { confirmation } from './confirmation';

  let { profiles, roots, count, disabled, conflict, onsave }: {
    profiles: QualityProfileSummary[]; roots: RootFolder[]; count: number;
    disabled: boolean; conflict: boolean; onsave: (patch: CollectionPatch) => Promise<boolean>;
  } = $props();
  let draft = $state<CollectionPatch>({});
  const patch = $derived(bulkPolicyPatch(draft));
  let reviewing = $state(false);
  function cancel() { if (!disabled) reviewing = false; }
  async function save() {
    if (await onsave(patch)) draft = {};
    reviewing = false;
  }
</script>

<fieldset disabled={disabled}>
  <legend>Edit selected collections</legend>
  <fieldset disabled={reviewing}>
    <legend>Changes</legend>
    {#snippet choices()}
      <option value={undefined}>No change</option><option value={true}>Yes</option><option value={false}>No</option>
    {/snippet}
    <label>Monitor collections <select bind:value={draft.monitored}>{@render choices()}</select></label>
    <label>Monitor library movies <select bind:value={draft.monitor_movies}>{@render choices()}</select></label>
    <label>Quality profile
      <select bind:value={draft.quality_profile_id}>
        <option value={undefined}>No change</option>
        {#each profiles as profile (profile.id)}<option value={profile.id}>{profile.name}</option>{/each}
      </select>
    </label>
    <label>Minimum availability
      <select bind:value={draft.minimum_availability}>
        <option value={undefined}>No change</option>
        {#each AVAILABILITIES as value}<option value={value}>{AVAILABILITY_LABELS[value]}</option>{/each}
      </select>
    </label>
    <label>Root folder
      <select bind:value={draft.root_folder_id}>
        <option value={undefined}>No change</option>
        {#each roots as root (root.id)}<option value={root.id}>{root.path}</option>{/each}
      </select>
    </label>
    <label>Search on add <select bind:value={draft.search_on_add}>{@render choices()}</select></label>
    <button disabled={conflict || !Object.keys(patch).length} onclick={() => reviewing = true}>Review changes</button>
  </fieldset>
  {#if conflict}<p role="status">Save or discard the open collection’s changes first.</p>{/if}
  {#if reviewing}
    <div role="group" aria-label="Confirm collection settings" {@attach confirmation(cancel)}>
      <p>Apply the changes above to {count} selected collection{count === 1 ? '' : 's'}?</p>
      {#if patch.monitor_movies !== undefined}
        <p>This will {patch.monitor_movies ? 'monitor' : 'unmonitor'} all movies already in the library for these collections.</p>
      {/if}
      <button onclick={cancel}>Cancel</button>
      <button disabled={conflict} onclick={save}>Confirm changes</button>
    </div>
  {/if}
</fieldset>
