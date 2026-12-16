<script lang="ts">
  import { onMount } from 'svelte';
  import { readListCleanup, previewListCleanup, setListCleanup } from './api';
  import type { CleanupMode, CleanupScope, CleanupRequest, CleanupStatus, CleanupPreview, ImportList, Tag } from './api.generated';

  let { list, tags, locked }: { list: ImportList; tags: Tag[]; locked: boolean } = $props();
  const labels: Record<CleanupMode, string> = {
    off: 'Off', log: 'Log only', unmonitor: 'Stop monitoring', tag: 'Apply a TV tag',
    remove_keep_files: 'Remove from library and keep files',
    remove_delete_files: 'Remove from library and delete files (preview only)'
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
    conflicting_policies: 'List policies disagree. No action was taken.',
    whole_library_confirmation_required: 'Cleanup would affect the whole library. No action was taken.',
    complete: 'All enabled lists reported complete membership.'
  };
  let current = $state<CleanupStatus | null>(null);
  let preview = $state<CleanupPreview | null>(null);
  let mode = $state<CleanupMode>('off');
  let scope = $state<CleanupScope>('attributed');
  let tag = $state<number | null>(null);
  let confirmed = $state(false);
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
      || !data.owners.every(owner => Array.isArray(owner.files))) { error = stale; return; }
    preview = data;
    expiry = setTimeout(() => {
      resetReview();
      error = 'This review expired. Request a new preview.';
    }, Math.max(0, data.expires_at * 1000 - Date.now()));
  }

  async function save(disable: boolean) {
    if (busy || uncertain || !current) return;
    if (!disable && (!ready || !confirmed || !preview?.preview_token
      || !same(preview.policy, policy) || preview.expires_at * 1000 <= Date.now())) return;
    const requested: CleanupRequest = disable ? { mode: 'off', scope: 'attributed', tag_id: null } : policy;
    const token = disable ? null : preview?.preview_token ?? null;
    resetReview();
    busy = true;
    const result = await setListCleanup(list, { policy: requested, preview_token: token });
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

<section aria-label={`Cleanup for ${list.name}`} aria-busy={busy}>
  <div class="row">
    <strong>Unattended cleanup</strong>
    <button type="button" disabled={busy} onclick={refresh}>Reload policy</button>
    {#if current && current.policy.mode !== 'off'}
      <button type="button" disabled={busy || uncertain} onclick={() => save(true)}>Disable cleanup</button>
    {/if}
  </div>
  {#if busy}<p role="status">Checking policy…</p>{/if}
  {#if error}<p role="alert">{error}</p>{/if}
  {#if notice}<p role="status">{notice}</p>{/if}
  {#if current && !uncertain}
    <p>Saved action <strong>{labels[current.policy.mode]}</strong> · Complete syncs {current.generation} · Last actions {current.last_effects}</p>
    <p>{reasons[current.reason] ?? current.reason.replaceAll('_', ' ')}</p>
    {#if !list.enabled}
      <p>Enable the list and sync it before reviewing cleanup.</p>
    {:else}
      <p>A title must be absent from every enabled list in this media library for two consecutive complete syncs. Editing a list can revoke cleanup.</p>
      <div class="row">
        <label>Cleanup action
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
          <label>TV tag
            <select bind:value={tag} disabled={busy} onchange={resetReview}>
              <option value={null}>Choose a TV tag</option>
              {#each tags as t (t.id)}<option value={t.id}>{t.label}</option>{/each}
            </select>
          </label>
          {#if !tags.length}<p>No TV tags available. Create a tag or reload the list settings.</p>{/if}
        {/if}
        {#if list.media_type === 'movies'}
          <label>Cleanup scope
            <select bind:value={scope} disabled={busy} onchange={resetReview}>
              <option value="attributed">Movies added by this list</option>
              <option value="whole_library">All movies, including manual additions</option>
            </select>
          </label>
        {/if}
        <button type="button" disabled={!ready} onclick={review}>Preview cleanup</button>
      </div>
      {#if preview && same(preview.policy, policy)}
        <div class="review">
          <p role="status"><strong>{preview.count} titles in scope</strong> · {labels[preview.policy.mode]}</p>
          {#if scope === 'whole_library'}<p>This policy includes movies added manually or by another list.</p>{/if}
          {#if preview.owners.length}
            <ol>
              {#each preview.owners as owner (owner.id)}
                <li>
                  <strong>{owner.title}</strong> · {list.media_type === 'tv' ? 'TVDB' : 'TMDB'} {owner.external_id}
                  · {owner.reason === 'retained_by_list' ? 'Still listed' : 'Absent from current lists'}
                  <div>{owner.path}</div>
                  {#if owner.files.length}
                    <div>{owner.file_effect === 'keep' ? 'Keep files' : owner.file_effect === 'permanent' ? 'Permanent deletion' : owner.file_effect.replace('recycle:', 'Recycle in ')}</div>
                    {#each owner.files as path}<div>{path}</div>{/each}
                  {:else}<div>No linked files</div>{/if}
                </li>
              {/each}
            </ol>
          {:else}<p>No titles match this scope yet.</p>{/if}
          {#if preview.preview_token}
            <p>This applies to future titles in the same scope. Saving will not change files now.</p>
            <label class="confirm"><input type="checkbox" bind:checked={confirmed} />
              I reviewed the titles and authorize unattended cleanup for {list.name}.</label>
            <button type="button" disabled={!confirmed || !ready} onclick={() => save(false)}>Enable unattended cleanup</button>
          {:else}
            <p role="status">Deleting files is unavailable. This preview cannot enable automatic deletion.</p>
          {/if}
          <button type="button" onclick={resetReview}>Cancel review</button>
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
