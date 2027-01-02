<script lang="ts">
  import { refreshOn } from './realtime';
  import { onMount, untrack } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { useTranslation } from './i18n';
  import ClientActions from './ClientActions.svelte';
  import QueueOverview from './QueueOverview.svelte';
  import SearchActivityPanel from './SearchActivityPanel.svelte';
  import type {
    ClientControlInput,
    ClientControlResult,
    MediaDomain,
    QueueObservation,
    QueueSnapshot,
    RefreshSchedule,
  } from './api.generated';
  import {
    controlDownload,
    createCommand,
    listCommands,
    listRefreshSchedules,
    type Result,
    type SettingsWriteState,
  } from './api';
  import { hashFor } from './routes';

  const tr = useTranslation();

  let {
    active = true,
    relatedWrite = 'idle',
    providerVersion = 0,
    onwrite = () => {},
  }: {
    active?: boolean;
    relatedWrite?: SettingsWriteState;
    providerVersion?: number;
    onwrite?: (state: SettingsWriteState) => void;
  } = $props();

  let schedules = $state<RefreshSchedule[]>([]);
  let reading = $state(false);
  let mutating = $state(false);
  let uncertain = $state(false);
  let error = $state('');
  let readError = $state('');
  let notice = $state('');
  let refreshNonce = $state(0);
  let pendingRefreshTarget = $state<{ provider_id: string; media_type: MediaDomain } | null>(null);

  const locked = $derived(mutating || uncertain || relatedWrite !== 'idle');
  let alive = true;
  let version = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let seenProviderVersion = -1;

  $effect(() => onwrite(mutating ? 'busy' : uncertain ? 'uncertain' : 'idle'));
  $effect(() => {
    const next = providerVersion;
    const shown = active;
    untrack(() => {
      if (next !== seenProviderVersion) {
        seenProviderVersion = next;
        ++version;
      }
      if (shown) void readSchedules();
      else clearTimeout(timer);
    });
  });

  function schedulePoll() {
    clearTimeout(timer);
    if (alive && active && !document.hidden) timer = setTimeout(() => void readSchedules(), 5000);
  }

  async function readSchedules(reconcile = false) {
    if (!alive || !active || document.hidden || reading || mutating) return false;
    if (relatedWrite === 'busy') {
      schedulePoll();
      return false;
    }
    const token = version;
    const mustVerifyCommand = reconcile && uncertain;
    const targetToCheck = pendingRefreshTarget;
    reading = true;
    clearTimeout(timer);
    readError = '';
    const [saved, commandsResult] = await Promise.all([
      listRefreshSchedules(),
      mustVerifyCommand
        ? listCommands({
            limit: 25,
            offset: 0,
            ...(targetToCheck ? { media_type: targetToCheck.media_type } : {}),
          })
        : Promise.resolve(null),
    ]);
    if (!alive || token !== version || document.hidden) {
      reading = false;
      schedulePoll();
      return false;
    }
    reading = false;
    if (saved.ok) {
      schedules = saved.data;
    } else {
      readError = saved.error;
    }
    if (mustVerifyCommand) {
      if (saved.ok && commandsResult?.ok) {
        const latest = targetToCheck
          ? commandsResult.data.items.find(
              item =>
                item.target.provider_id === targetToCheck.provider_id &&
                item.target.media_type === targetToCheck.media_type,
            )
          : commandsResult.data.items[0];
        uncertain = false;
        pendingRefreshTarget = null;
        error = '';
        notice = latest
          ? `Readback complete. Latest refresh command ${latest.id} is ${latest.status}. Inspect the queue before issuing another request.`
          : 'Readback complete. No matching refresh command was found in recent history. Inspect the queue before retrying.';
      } else if (commandsResult && !commandsResult.ok) {
        readError = readError ? `${readError} ${commandsResult.error}` : commandsResult.error;
      }
    } else if (reconcile && saved.ok) {
      error = '';
      notice = 'Activity refreshed. Inspect the current queue before issuing another request.';
    }
    schedulePoll();
    return saved.ok && (!mustVerifyCommand || Boolean(commandsResult?.ok));
  }

  async function reloadActivity() {
    if (mutating || reading || relatedWrite === 'busy') return;
    refreshNonce++;
    await readSchedules(true);
  }

  // Receipt attempt fencing: a reread, filter or navigation must not unlock a receipt on the same observation.
  const attempts = new SvelteMap<string, Result<ClientControlResult> | null>();
  const refusals = new SvelteMap<string, string>();
  const storageKey = (receipt: string) => `hrrdarr:client-control:${receipt}`;

  function attemptFor(receipt: string | null, command: string | null): Result<ClientControlResult> | null | undefined {
    if (!receipt || !command) return;
    const key = `${receipt}:${command}`;
    if (attempts.has(key)) return attempts.get(key);
    try {
      if (sessionStorage.getItem(storageKey(receipt)) === command) {
        return { ok: false, error: 'No acknowledgement was saved for this request.' };
      }
    } catch {
      // Tab storage is optional; the server also fences each receipt and command.
    }
  }

  async function control(receipt: string, input: ClientControlInput) {
    if (!active || reading || locked || attemptFor(receipt, input.command_id) !== undefined) return;
    const key = `${receipt}:${input.command_id}`;
    mutating = true;
    clearTimeout(timer);
    notice = error = '';
    attempts.set(key, null);
    refusals.delete(receipt);
    try {
      sessionStorage.setItem(storageKey(receipt), input.command_id);
    } catch {
      notice = 'This tab cannot save the pending action across a page reload.';
    }
    const result = await controlDownload(receipt, input);
    attempts.set(key, result);
    if (result.ok || (result.status !== undefined && result.status >= 400 && result.status < 500)) {
      if (!result.ok) {
        refusals.set(
          receipt,
          result.code === 'command_conflict'
            ? 'The download changed in the meantime. Nothing was sent to the client. Check the row, then try again.'
            : result.error,
        );
      }
      try {
        sessionStorage.removeItem(storageKey(receipt));
      } catch {
        // Retained marker only blocks the old observation.
      }
    }
    mutating = false;
    schedulePoll();
  }

  type RefreshScope = Pick<QueueSnapshot, 'target' | 'provider_revision'> & { name: string; media: string };

  async function refreshScopes(scopes: readonly RefreshScope[]) {
    if (reading || locked || !scopes.length) return;
    const token = version;
    mutating = true;
    clearTimeout(timer);
    error = '';
    notice = '';
    const failures: string[] = [];
    let accepted = 0;
    // Keep one write lock and one summary across the batch. A later success
    // cannot erase an earlier failure or unlock an ambiguous submission.
    for (const scope of scopes) {
      const result = await createCommand({
        name: 'refresh_downloads',
        target: scope.target,
        provider_revision: scope.provider_revision,
        priority: 'normal',
      });
      if (!alive || token !== version) {
        mutating = false;
        schedulePoll();
        return;
      }
      if (result.ok) {
        accepted++;
        continue;
      }
      failures.push(`${scope.name} · ${scope.media}: ${result.error}${result.code ? ` (${result.code})` : ''}`);
      uncertain = result.status === undefined || result.status >= 500;
      if (uncertain) {
        pendingRefreshTarget = scope.target;
        const remaining = scopes.length - accepted - failures.length;
        if (remaining) failures.push(`${remaining} remaining scopes were skipped.`);
        break;
      }
    }
    error = failures.join(' ');
    if (accepted) {
      notice = scopes.length === 1
        ? 'Refresh command accepted. Enabled import policies can process confirmed completed downloads.'
        : `${accepted} of ${scopes.length} refresh commands accepted. Enabled import policies can process confirmed completed downloads.`;
      refreshNonce++;
    }
    mutating = false;
    schedulePoll();
  }

  onMount(() => {
    alive = true;
    void readSchedules();
    const visibility = () => {
      clearTimeout(timer);
      if (!document.hidden && active) void readSchedules();
    };
    const unsubscribe = refreshOn(['queue', 'command'], visibility);
    document.addEventListener('visibilitychange', visibility);
    return () => {
      unsubscribe(); alive = false;
      ++version;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', visibility);
    };
  });
</script>

<svelte:window
  onbeforeunload={event => {
    if (mutating || uncertain) {
      event.preventDefault();
      event.returnValue = '';
    }
  }}
/>

<section aria-labelledby="activity-heading" aria-busy={reading || mutating || relatedWrite === 'busy'}>
  {#if relatedWrite !== 'idle'}
    <p role="alert">{tr('Provider or download-handling changes have a pending or unknown outcome. Resolve them in Providers before another queue request.')}</p>
  {/if}
  {#if uncertain}
    <p role="alert">{tr('The request may have committed. Related writes remain blocked until a complete readback. Reload activity to inspect saved state.')}</p>
  {/if}
  <div class="heading">
    <div>
      <h1 id="activity-heading">{tr('Activity')}</h1>
      <p>
        {tr('Unified download queue across clients and libraries. Completed-download handling, refresh schedules, and command history live under')}
        <a href={hashFor('providers')}>{tr('Download client settings')}</a>.
      </p>
    </div>
    <button type="button" disabled={reading || mutating} onclick={reloadActivity}>{tr('Reload activity')}</button>
  </div>
  {#if reading}<p role="status">{tr('Reading activity…')}</p>{/if}
  {#if mutating}<p role="status">{tr('Saving request…')}</p>{/if}
  {#if error}<p class="error" role="alert">{tr(error)}</p>{/if}
  {#if readError}<p class="error" role="alert">{readError}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}

  {#snippet clientControls(source: QueueSnapshot, item: QueueObservation, client: string, busy: boolean)}
    <ClientActions
      snapshot={source}
      {item}
      {client}
      disabled={busy || reading || locked}
      attempt={attemptFor(item.receipt_id, source.command_id)}
      oncontrol={control}
      refused={item.receipt_id ? refusals.get(item.receipt_id) : undefined}
      ondismiss={() => { if (item.receipt_id) refusals.delete(item.receipt_id); }}
    />
  {/snippet}

  {#if active}
    <QueueOverview
      {schedules}
      providerVersion={providerVersion + refreshNonce}
      {clientControls}
      disabled={reading || locked}
      onrefresh={refreshScopes}
    />
  {/if}

  <SearchActivityPanel {active} />
</section>

<style>
  .heading { display: flex; justify-content: space-between; align-items: start; gap: 1rem; }
  a { color: var(--link, #194a8e); text-underline-offset: .15em; }
  @media (max-width: 700px) {
    .heading { flex-wrap: wrap; }
  }
</style>
