<script lang="ts">
  import { formatSeconds } from './instant';
  import { onMount } from 'svelte';
  import { downloadFailures, failurePolicy, recoverDownloadFailure } from './api';
  import { targetLabel } from './target-label';
  import type { ApiPage, DownloadFailure, DownloadFailurePolicy, FailureRecoveryAction, MediaDomain, Provider } from './api.generated';

  let { provider, media, locked, onbusy }: {
    provider: Provider;
    media: MediaDomain;
    locked: boolean;
    onbusy: (value: boolean) => void;
  } = $props();
  const actions = ['retry', 'blocklist'] as const;
  let policy = $state<DownloadFailurePolicy | null>(null);
  let page = $state<ApiPage<DownloadFailure> | null>(null);
  let reading = $state(false), writing = $state(false), error = $state(''), notice = $state('');

  async function read(offset = 0) {
    if (reading || writing) return;
    reading = true;
    error = notice = '';
    const [saved, history] = await Promise.all([
      failurePolicy(provider.id, media),
      downloadFailures(provider.id, media, offset)
    ]);
    reading = false;
    policy = saved.ok ? saved.data : null;
    page = history.ok ? history.data : null;
    if (!saved.ok) error = saved.error;
    else if (!history.ok) error = history.error;
    else if (saved.data.provider_revision !== provider.revision) error = 'The provider changed. Reload the provider before editing failure settings.';
  }
  onMount(() => { void read(); });

  async function recover(item: DownloadFailure, action: FailureRecoveryAction) {
    if (!policy || locked || reading || writing || item.provider_revision !== provider.revision ||
        policy.provider_revision !== provider.revision || !item.snapshot_command_id) return;
    const description = action === 'retry'
      ? 'Request one background replacement search on the original indexer and client'
      : 'Release the target for future grabs without starting a search';
    if (!window.confirm(`${description} for ${item.title} (${targetLabel(item.target, item.target_name)}) on ${provider.name}? This is a one-time choice. Blocking, client jobs and files will stay unchanged.`)) return;
    const offset = page?.offset ?? 0;
    writing = true;
    onbusy(true);
    notice = error = '';
    const result = await recoverDownloadFailure({
      action,
      receipt: {
        provider_id: provider.id, provider_revision: provider.revision, media_type: media,
        target: item.target, receipt_id: item.receipt_id, command_id: item.snapshot_command_id,
        policy_revision: policy.revision, confirm: true
      }
    });
    writing = false;
    await read(offset);
    onbusy(false);
    if (!result.ok) {
      error = `${result.error} Check the client snapshot, current policy and target eligibility before trying again.`;
    } else if (!error) {
      notice = action === 'retry' ? 'Background replacement search requested.' : 'Target released for future grabs.';
    }
  }

  async function toggle(key: 'retry' | 'blocklist') {
    if (!policy || locked || reading || writing || policy.provider_revision !== provider.revision) return;
    const action = key === 'retry' ? 'automatic replacement searches' : 'title blocklisting';
    if (!window.confirm(`${policy[key] ? 'Disable' : 'Enable'} ${action} for future ${media === 'tv' ? 'TV' : 'movie'} failures on ${provider.name}?`)) return;
    writing = true;
    onbusy(true);
    notice = error = '';
    const result = await failurePolicy(provider.id, media, { ...policy, [key]: !policy[key] });
    writing = false;
    onbusy(false);
    if (result.ok) {
      policy = result.data;
      notice = 'Failure settings saved.';
    } else {
      policy = null;
      error = `${result.error} Reload failure settings to check what was saved.`;
    }
  }
</script>

<fieldset>
  <legend>{media === 'tv' ? 'TV' : 'Movie'} failures</legend>
  {#if reading}<p role="status">Reading failure settings and history...</p>{/if}
  {#if writing}<p role="status">Saving failure settings...</p>{/if}
  {#if error}<p role="alert">{error}</p>{/if}
  {#if notice}<p role="status">{notice}</p>{/if}
  <div class="actions">
    {#if policy}
      {#each actions as key}
        <button type="button" aria-pressed={policy[key]} disabled={locked || reading || writing || policy.provider_revision !== provider.revision} onclick={() => toggle(key)}>
          {key === 'retry' ? 'Automatic replacement' : 'Blocklist title'} {policy[key] ? 'on' : 'off'}
        </button>
      {/each}
    {/if}
    <button type="button" disabled={reading || writing} onclick={() => read()}>Reload failure settings</button>
  </div>
  {#if page}
    {#if !page.total}<p>No confirmed failures recorded.</p>
    {:else}
      <ul>
        {#each page.items as item (item.receipt_id)}
          <li>{formatSeconds(item.failed_at)} &middot; {item.manual ? 'Marked manually' : 'Client failure'} &middot; {item.title} ({targetLabel(item.target, item.target_name)})
            &middot; {item.blocklisted ? 'Title blocked' : 'Title allowed'} &middot; Replacement {item.replacement}
            {#if item.command_id}<code>{item.command_id}</code>{/if}
            {#if item.recovery_action && item.recovery_at !== null}
              <small>Manual {item.recovery_action} on {formatSeconds(item.recovery_at)}</small>
            {:else if item.replacement === 'disabled' || item.replacement === 'skipped'}
              {#if item.provider_revision !== provider.revision}
                <small>Client settings have changed. This receipt belongs to an earlier revision.</small>
              {:else if !item.snapshot_command_id}
                <small>Refresh the client queue to verify the original job.</small>
              {:else}
                <div class="actions">
                  <button type="button" disabled={locked || reading || writing || policy?.provider_revision !== provider.revision} onclick={() => recover(item, 'retry')}>Search for replacement</button>
                  <button type="button" disabled={locked || reading || writing || policy?.provider_revision !== provider.revision} onclick={() => recover(item, 'release')}>Release target without search</button>
                </div>
              {/if}
            {/if}
          </li>
        {/each}
      </ul>
      {#if page.total > page.limit}
        <button type="button" disabled={reading || writing || !page.offset} onclick={() => read(page!.offset - page!.limit)}>Previous failures</button>
        <button type="button" disabled={reading || writing || page.offset + page.limit >= page.total || page.offset + page.limit > 10000} onclick={() => read(page!.offset + page!.limit)}>Next failures</button>
      {/if}
    {/if}
  {/if}
</fieldset>
