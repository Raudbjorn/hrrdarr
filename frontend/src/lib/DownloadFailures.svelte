<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { formatSeconds } from './instant';
  import { onMount } from 'svelte';
  import { downloadFailures, failurePolicy, recoverDownloadFailure } from './api';
  import { targetLabel } from './target-label';
  import type { ApiPage, DownloadFailure, DownloadFailurePolicy, MediaDomain, Provider } from './api.generated';

  const tr = useTranslation();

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

  async function recover(item: DownloadFailure) {
    if (!policy || locked || reading || writing || item.provider_revision !== provider.revision ||
        policy.provider_revision !== provider.revision || !item.snapshot_command_id) return;
    const description = 'Request one background replacement search on the original indexer and client';
    if (!await confirmAction(`${description} for ${item.title} (${targetLabel(item.target, item.target_name)}) on ${provider.name}? This is a one-time choice. Blocking, client jobs and files will stay unchanged.`)) return;
    const offset = page?.offset ?? 0;
    writing = true;
    onbusy(true);
    notice = error = '';
    const result = await recoverDownloadFailure({
      action: 'retry',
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
      notice = 'Background replacement search requested.';
    }
  }

  async function toggle(key: 'retry' | 'blocklist') {
    if (!policy || locked || reading || writing || policy.provider_revision !== provider.revision) return;
    // Until the settings are saved once, a failed title is blocked only at the indexer it came from.
    const widens = policy.revision === null && (key === 'blocklist' ? !policy.blocklist : policy.blocklist)
      ? ' From then on, a failed title is blocked at every indexer, not only at the one it came from.' : '';
    const action = key === 'retry' ? 'automatic replacement searches' : 'title blocklisting';
    if (!await confirmAction(`${policy[key] ? 'Disable' : 'Enable'} ${action} for future ${media === 'tv' ? 'TV' : 'movie'} failures on ${provider.name}?${widens}`)) return;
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
  <legend>{media === 'tv' ? tr('TV') : tr('Movie')} {tr("failures")}</legend>
  {#if reading}<p role="status">Reading failure settings and history...</p>{/if}
  {#if writing}<p role="status">{tr("Saving failure settings...")}</p>{/if}
  {#if error}<p role="alert">{tr(error)}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}
  <div class="actions">
    {#if policy}
      {#each actions as key}
        <button type="button" aria-pressed={policy[key]} disabled={locked || reading || writing || policy.provider_revision !== provider.revision} onclick={() => toggle(key)}>
          {key === 'retry' ? tr('Automatic replacement') : tr('Blocklist title')} {policy[key] ? 'on' : 'off'}
        </button>
      {/each}
    {/if}
    <button type="button" disabled={reading || writing} onclick={() => read()}>{tr("Reload failure settings")}</button>
  </div>
  {#if page}
    {#if !page.total}<p>{tr("No confirmed failures recorded.")}</p>
    {:else}
      <ul>
        {#each page.items as item (item.receipt_id)}
          <li>{formatSeconds(item.failed_at)} &middot; {item.imported ? tr('Imported outside the queue') : item.vanished ? tr('No longer in the client') : item.manual ? tr('Marked manually') : tr('Client failure')} &middot; {item.title} ({targetLabel(item.target, item.target_name)})
            &middot; {item.allowed ? tr('Allowed again') : item.blocklisted ? tr('Title blocked') : tr('Only this release blocked')} {tr("· Replacement")} {item.replacement}
            {#if item.command_id}<code>{item.command_id}</code>{/if}
            {#if item.recovery_action && item.recovery_at !== null}
              <small>{tr("Manual")} {item.recovery_action} on {formatSeconds(item.recovery_at)}</small>
            {:else if item.replacement === 'disabled' || item.replacement === 'skipped'}
              {#if item.provider_revision !== provider.revision}
                <small>{tr("Client settings have changed. This receipt belongs to an earlier revision.")}</small>
              {:else if !item.snapshot_command_id}
                <small>{tr("Refresh the client queue to verify the original job.")}</small>
              {:else}
                <div class="actions">
                  <button type="button" disabled={locked || reading || writing || policy?.provider_revision !== provider.revision} onclick={() => recover(item)}>{tr("Search for replacement")}</button>
                </div>
              {/if}
            {/if}
          </li>
        {/each}
      </ul>
      {#if page.total > page.limit}
        <button type="button" disabled={reading || writing || !page.offset} onclick={() => read(page!.offset - page!.limit)}>{tr("Previous failures")}</button>
        <button type="button" disabled={reading || writing || page.offset + page.limit >= page.total || page.offset + page.limit > 10000} onclick={() => read(page!.offset + page!.limit)}>{tr("Next failures")}</button>
      {/if}
    {/if}
  {/if}
</fieldset>
