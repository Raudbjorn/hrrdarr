<script lang="ts">
  import { useTranslation } from './i18n';
  import type { CollectionPatch, QualityProfileSummary, RootFolder } from './api.generated';
  import { AVAILABILITIES, AVAILABILITY_LABELS, bulkPolicyPatch } from './collections-view';
  import { confirmation } from './confirmation';

  const tr = useTranslation();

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
  <legend>{tr("Edit selected collections")}</legend>
  <fieldset disabled={reviewing}>
    <legend>{tr("Changes")}</legend>
    {#snippet choices()}
      <option value={undefined}>{tr("No change")}</option><option value={true}>{tr("Yes")}</option><option value={false}>No</option>
    {/snippet}
    <label>{tr("Monitor collections")} <select bind:value={draft.monitored}>{@render choices()}</select></label>
    <label>Monitor library movies <select bind:value={draft.monitor_movies}>{@render choices()}</select></label>
    <label>{tr("Quality profile")}
      <select bind:value={draft.quality_profile_id}>
        <option value={undefined}>{tr("No change")}</option>
        {#each profiles as profile (profile.id)}<option value={profile.id}>{profile.name}</option>{/each}
      </select>
    </label>
    <label>{tr("Minimum availability")}
      <select bind:value={draft.minimum_availability}>
        <option value={undefined}>{tr("No change")}</option>
        {#each AVAILABILITIES as value}<option value={value}>{AVAILABILITY_LABELS[value]}</option>{/each}
      </select>
    </label>
    <label>{tr("Root folder")}
      <select bind:value={draft.root_folder_id}>
        <option value={undefined}>{tr("No change")}</option>
        {#each roots as root (root.id)}<option value={root.id}>{root.path}</option>{/each}
      </select>
    </label>
    <label>{tr("Search on add")} <select bind:value={draft.search_on_add}>{@render choices()}</select></label>
    <button disabled={conflict || !Object.keys(patch).length} onclick={() => reviewing = true}>{tr("Review changes")}</button>
  </fieldset>
  {#if conflict}<p role="status">{tr("Save or discard the open collection’s changes first.")}</p>{/if}
  {#if reviewing}
    <div role="group" aria-label={tr("Confirm collection settings")} {@attach confirmation(cancel)}>
      <p>{tr("Apply the changes above to")} {count} {tr("selected collection")}{count === 1 ? '' : 's'}?</p>
      {#if patch.monitor_movies !== undefined}
        <p>{tr("This will")} {patch.monitor_movies ? 'monitor' : 'unmonitor'} {tr("all movies already in the library for these collections.")}</p>
      {/if}
      <button onclick={cancel}>{tr("Cancel")}</button>
      <button aria-keyshortcuts="Control+s Meta+s" disabled={conflict} onclick={save}>{tr("Confirm changes")}</button>
    </div>
  {/if}
</fieldset>
