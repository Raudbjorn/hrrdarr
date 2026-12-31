<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount } from 'svelte';
  import { readListCleanup, previewListCleanup, setListCleanup } from './api';
  import type { CleanupConfirmation, CleanupMode, CleanupScope, CleanupRequest, CleanupStatus, CleanupPreview, ImportList, Tag } from './api.generated';

  const tr = useTranslation();

  let { list, tags, locked }: { list: ImportList; tags: Tag[]; locked: boolean } = $props();
  const labels: Record<CleanupMode, string> = {
    off: 'Off', log: 'Log only', unmonitor: 'Stop monitoring', tag: 'Apply a TV tag',
    remove_keep_files: 'Remove from library and keep files',
    remove_delete_files: 'Remove from library and delete files'
  };
  const reasons: Record<string, string> = {
    awaiting_sync: 'Sync all enabled lists to prepare a review.',
    awaiting_participants: 'Waiting for the other enabled lists to finish syncing.',
    consent_changed: 'Waiting for two new complete syncs after the policy change.',
    incomplete_run: 'A sync failed or was interrupted. The absence count was reset.',
    empty_or_unresolved: 'A list was empty or had unresolved titles. No action was taken.',
    completeness_unproven: 'Only full custom lists with direct catalog IDs can confirm absence.',
    stale_generation: 'A list snapshot expired. Sync all enabled lists again.',
    owner_blocked: 'An active operation or retained history prevented a change.',
    owner_inventory_incomplete: 'The library exceeds the review limits or lacks catalog IDs.',
    conflicting_policies: 'List policies disagree and not every policy allows skipping those titles. No action was taken.',
    conflicting_owners_skipped: 'Titles covered by disagreeing policies were left alone. The rest were processed.',
    complete_wipe_confirmation_required: 'Every title in the library would be affected at once. Review and confirm a complete wipe. No action was taken.',
    whole_library_confirmation_required: 'Cleanup would affect the whole library. No action was taken.',
    complete: 'All enabled lists reported complete membership.'
  };
  let current = $state<CleanupStatus | null>(null);
  let preview = $state<CleanupPreview | null>(null);
  let mode = $state<CleanupMode>('off');
  let scope = $state<CleanupScope>('attributed');
  let tag = $state<number | null>(null);
  const confirmationText: Record<CleanupConfirmation, string> = {
    whole_library: 'I understand this covers every movie, including ones added manually or by other lists.',
    conflicting_policies: 'Another list\'s cleanup policy disagrees for some titles. Leave those titles alone and act on the rest.',
    complete_wipe: 'Every title in scope is absent right now. Allow cleanup to act on all of them at once.'
  };
  let confirmed = $state(false);
  let confirmations = $state<CleanupConfirmation[]>([]);
  let busy = $state(false);
  let error = $state('');
  let notice = $state('');
  let uncertain = $state(false);
  let alive = true;
  let expiry: ReturnType<typeof setTimeout> | undefined;
  const policy = $derived<CleanupRequest>({ mode, scope, tag_id: mode === 'tag' ? tag : null });
  const ready = $derived(!busy && !locked && !uncertain && list.enabled && mode !== 'off'
    && (mode !== 'tag' || tags.some(t => t.id === tag)));
  const same = (a: CleanupRequest, b: CleanupRequest) =>
    a.mode === b.mode && a.tag_id === b.tag_id && a.scope === b.scope;
  const matches = (data: CleanupStatus | CleanupPreview) =>
    data?.list_id === list.id && data?.media_type === list.media_type && data?.revision === list.revision;
  const stale = 'The list changed. Reload import lists and review the current settings.';

  function resetReview() {
    clearTimeout(expiry);
    preview = null;
    confirmed = false;
    confirmations = [];
    notice = '';
    error = '';
  }
  onMount(() => {
    void refresh();
    return () => { alive = false; clearTimeout(expiry); };
  });

  async function refresh() {
    if (busy) return;
    busy = true;
    resetReview();
    const result = await readListCleanup(list);
    if (!alive) return;
    busy = false;
    current = null;
    if (!result.ok) {
      error = result.status === 401 ? 'Sign in as an administrator to manage cleanup.' : result.error;
      return;
    }
    if (!matches(result.data) || !result.data.policy) { error = stale; return; }
    current = result.data;
    uncertain = false;
    mode = current.policy.mode;
    scope = current.policy.scope;
    tag = current.policy.tag_id;
  }

  async function review() {
    if (!ready) return;
    resetReview();
    busy = true;
    const result = await previewListCleanup(list, policy);
    if (!alive) return;
    busy = false;
    if (!result.ok) { error = result.error; return; }
    const data = result.data;
    if (!matches(data) || !data.policy || !same(data.policy, policy)
      || !Array.isArray(data.owners) || data.count !== data.owners.length
      || !data.owners.every(owner => Array.isArray(owner.files))
      || !Array.isArray(data.confirmations)) { error = stale; return; }
    preview = data;
    expiry = setTimeout(() => {
      resetReview();
      error = 'This review expired. Request a new preview.';
    }, Math.max(0, data.expires_at * 1000 - Date.now()));
  }

  const allConfirmed = $derived(!!preview && preview.confirmations.every(c => confirmations.includes(c)));

  async function save(disable: boolean) {
    if (busy || uncertain || !current) return;
    if (!disable && (!ready || !confirmed || !allConfirmed || !preview?.preview_token
      || !same(preview.policy, policy) || preview.expires_at * 1000 <= Date.now())) return;
    const requested: CleanupRequest = disable ? { mode: 'off', scope: 'attributed', tag_id: null } : policy;
    const token = disable ? null : preview?.preview_token ?? null;
    const given = disable ? [] : (preview?.confirmations ?? []).filter(c => confirmations.includes(c));
    resetReview();
    busy = true;
    const result = await setListCleanup(list, { policy: requested, preview_token: token, confirmations: given });
    if (!alive) return;
    busy = false;
    if (!result.ok) {
      uncertain = !result.status || result.status >= 500;
      error = uncertain ? 'The save could not be confirmed. Reload the policy before trying again.' : result.error;
      return;
    }
    if (!matches(result.data) || !result.data.policy || !same(result.data.policy, requested)) {
      uncertain = true;
      error = 'The saved policy did not match. Reload the policy to verify it.';
      return;
    }
    current = result.data;
    mode = requested.mode;
    scope = requested.scope;
    tag = requested.tag_id;
    notice = disable ? 'Unattended cleanup disabled.' : 'Policy saved. Two new complete syncs are required before any action.';
  }
</script>

<section aria-label={tr('Cleanup for {0}', { 0: list.name })} aria-busy={busy}>
  <div class="row">
    <strong>{tr("Unattended cleanup")}</strong>
    <button type="button" disabled={busy} onclick={refresh}>{tr("Reload policy")}</button>
    {#if current && current.policy.mode !== 'off'}
      <button type="button" disabled={busy || uncertain} onclick={() => save(true)}>{tr("Disable cleanup")}</button>
    {/if}
  </div>
  {#if busy}<p role="status">{tr("Checking policy…")}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  {#if current && !uncertain}
    <p>{tr("Saved action")} <strong>{labels[current.policy.mode]}</strong> {tr("· Complete syncs")} {current.generation} {tr("· Last actions")} {current.last_effects}</p>
    {#if current.blocked_reason}
      <p role="status">The last file removal stopped ({current.blocked_reason.replaceAll('_', ' ')}{tr("). Files it already removed stay removed. The title stays in the library and later complete syncs try again.")}</p>
    {/if}
    {#if current.pending_effects > 0}
      <p role="status">{current.pending_effects} {current.pending_effects === 1 ? 'removal is' : 'removals are'} {tr("waiting to delete files. Disabling cleanup stops removals that have not started.")}</p>
    {/if}
    <p>{reasons[current.reason] ?? current.reason.replaceAll('_', ' ')}</p>
    {#if !list.enabled}
      <p>{tr("Enable the list and sync it before reviewing cleanup.")}</p>
    {:else}
      <p>{tr("A title must be absent from every enabled list in this media library for two consecutive complete syncs. Editing a list can revoke cleanup.")}</p>
      <div class="row">
        <label>{tr("Cleanup action")}
          <select bind:value={mode} disabled={busy} onchange={resetReview}>
            <option value="off">Choose an action</option>
            <option value="log">{labels.log}</option>
            <option value="unmonitor">{labels.unmonitor}</option>
            {#if list.media_type === 'tv'}
              <option value="tag">{labels.tag}</option>
            {:else}
              <option value="remove_keep_files">{labels.remove_keep_files}</option>
              <option value="remove_delete_files">{labels.remove_delete_files}</option>
            {/if}
          </select>
        </label>
        {#if mode === 'tag'}
          <label>{tr("TV tag")}
            <select bind:value={tag} disabled={busy} onchange={resetReview}>
              <option value={null}>{tr("Choose a TV tag")}</option>
              {#each tags as t (t.id)}<option value={t.id}>{t.label}</option>{/each}
            </select>
          </label>
          {#if !tags.length}<p>{tr("No TV tags available. Create a tag or reload the list settings.")}</p>{/if}
        {/if}
        {#if list.media_type === 'movies'}
          <label>{tr("Cleanup scope")}
            <select bind:value={scope} disabled={busy} onchange={resetReview}>
              <option value="attributed">{tr("Movies added by this list")}</option>
              <option value="whole_library">{tr("All movies, including manual additions")}</option>
            </select>
          </label>
        {/if}
        <button type="button" disabled={!ready} onclick={review}>{tr("Preview cleanup")}</button>
      </div>
      {#if preview && same(preview.policy, policy)}
        <div class="review">
          <p role="status"><strong>{preview.count} titles in scope</strong> · {labels[preview.policy.mode]}</p>
          {#if preview.owners.length}
            <ol>
              {#each preview.owners as owner (owner.id)}
                <li>
                  <strong>{owner.title}</strong> · {list.media_type === 'tv' ? 'TVDB' : 'TMDB'} {owner.external_id}
                  · {owner.reason === 'retained_by_list' ? tr('Still listed') : tr('Absent from current lists')}
                  <div>{owner.path}</div>
                  {#if owner.files.length}
                    <div>{owner.file_effect === 'keep' ? tr('Keep files') : owner.file_effect === 'permanent' ? tr('Permanent deletion') : owner.file_effect.replace('recycle:', 'Recycle in ')}</div>
                    {#each owner.files as path}<div>{path}</div>{/each}
                  {:else}<div>{tr("No linked files")}</div>{/if}
                </li>
              {/each}
            </ol>
          {:else}<p>{tr("No titles match this scope yet.")}</p>{/if}
          {#if preview.preview_token}
            <p>{tr("This applies to future titles in the same scope. Saving will not change files now.")}</p>
            {#if preview.policy.mode === 'remove_delete_files'}
              <p>{tr("After two complete syncs, a background task deletes each removed title's files as listed above, then removes the title. Disabling cleanup stops removals that have not started.")}</p>
            {/if}
            {#each preview.confirmations as c (c)}
              <label class="confirm"><input type="checkbox" bind:group={confirmations} value={c} />
                {confirmationText[c]}</label>
            {/each}
            <label class="confirm"><input type="checkbox" bind:checked={confirmed} />
              {tr("I reviewed the titles and authorize unattended cleanup for")} {list.name}.</label>
            <button type="button" disabled={!confirmed || !allConfirmed || !ready} onclick={() => save(false)}>{tr("Enable unattended cleanup")}</button>
          {:else}
            <p role="status">{tr("This preview cannot enable cleanup. Request a new preview.")}</p>
          {/if}
          <button type="button" onclick={resetReview}>{tr("Cancel review")}</button>
        </div>
      {/if}
    {/if}
  {/if}
</section>

<style>
  section { margin-block: .75rem; padding: .875rem; border: 1px solid #bccbd6; border-radius: .4rem; overflow-wrap: anywhere; }
  .row { display: flex; flex-wrap: wrap; align-items: end; gap: .6rem; }
  .row strong { margin-right: auto; align-self: center; }
  label { display: grid; gap: .25rem; min-width: 0; }
  select { max-width: 100%; }
  p { margin-block: .65rem; }
  .review { margin-top: .8rem; padding-top: .25rem; border-top: 1px solid #bccbd6; }
  ol { max-height: 22rem; overflow-y: auto; padding-inline-start: 1.8rem; }
  li { padding-block: .4rem; }
  .confirm { display: flex; align-items: baseline; gap: .5rem; margin-block: .8rem; }
</style>
