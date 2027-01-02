<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { useTranslation } from './i18n';
  import { formatSeconds } from './instant';
  import { onMount } from 'svelte';
  import { canManageProcess, installRelease, releaseChecks, updateStatus } from './api';
  import type { ReleaseChecks, ReleaseCheckResult, ReleaseInstallation, UpdateStatus } from './api.generated';
  import { hashFor } from './routes';
  import ReleaseChangelog from '../features/system/ReleaseChangelog.svelte';

  const tr = useTranslation();

  const pollIntervalMs = 1000;
  const reconnectIntervalMs = 3000;
  const pollLimitMs = 3 * 60 * 1000;
  let status = $state<UpdateStatus | null>(null);
  let report = $state<ReleaseChecks | null>(null);
  let busy = $state(false);
  let checking = $state(false);
  let waiting = $state('');
  let reconnecting = $state(false);
  let unconfirmed = $state(false);
  let error = $state('');
  let needsCheck = $state(false);
  let mounted = false;
  let timer: number | undefined;
  let deadline = 0;
  let previous: ReleaseInstallation | undefined;

  const newest = $derived(report?.history[0]);
  const last = $derived(report?.installations?.[0]);
  const candidate = $derived(newest?.result.state === 'available' ? newest.result.version : '');
  const unavailable = $derived(report?.unsupported ?? report?.install_unavailable);
  const eligible = $derived(canManageProcess() && report?.unsupported === null &&
    report.install_unavailable === null && !report.checking && !waiting && !needsCheck && !error &&
    status && candidate && candidate !== status.version && Array.isArray(report.installations) &&
    !(last?.version === candidate && last.state === 'installed'));
  const stamp = (seconds: number) => formatSeconds(seconds);

  function describe(result: ReleaseCheckResult) {
    switch (result.state) {
      case 'available': return 'Verified release ' + result.version + ' is newer.';
      case 'current': return 'The signed release matches the running version.';
      case 'failed': return 'Check failed. ' + result.reason;
    }
  }

  function outcome(entry: ReleaseInstallation) {
    switch (entry.state) {
      case 'pending': return 'Installation of ' + entry.version + ' is pending.';
      case 'installed': return 'Installed hrrdarr ' + entry.version + '.';
      case 'restored': return 'Restored hrrdarr ' + entry.previous_version + ' after trying ' + entry.version + '.';
      case 'failed': return 'Installation of ' + entry.version + ' failed.';
    }
  }

  function schedule() {
    if (!deadline) deadline = Date.now() + pollLimitMs;
    if (Date.now() >= deadline) {
      error = 'Update status may be stale. Refresh updates to reconnect.';
      return;
    }
    timer = window.setTimeout(() => void load(false, true), reconnecting ? reconnectIntervalMs : pollIntervalMs);
  }

  async function load(manual = false, polling = false) {
    if (busy || (manual && (waiting || report?.checking))) return;
    window.clearTimeout(timer);
    if (!polling) deadline = 0;
    busy = true;
    checking = manual;
    error = '';
    const [running, result] = await Promise.all([updateStatus(), releaseChecks(manual)]);
    if (!mounted) return;
    busy = false;
    checking = false;
    if (!result.ok || !running.ok) {
      if (waiting) {
        reconnecting = true;
        schedule();
      } else {
        if (running.ok) status = running.data;
        error = !result.ok && result.status === 404
          ? 'Release checks require administrator sign-in on this deployment.'
          : 'Could not read update status. Refresh updates to retry.';
      }
      return;
    }
    status = running.data;
    report = result.data;
    reconnecting = false;
    if (manual) needsCheck = false;
    // A restart can interrupt the POST response. Only a new journal entry
    // or a transition out of pending settles this particular request.
    if (last?.state === 'pending') {
      waiting = last.version;
      unconfirmed = false;
      previous = undefined;
    } else if (waiting && last?.version === waiting &&
        (!previous || last.version !== previous.version || last.at !== previous.at || last.state !== previous.state)) {
      waiting = '';
      unconfirmed = false;
      needsCheck = last.state !== 'installed';
    }
    if (report.checking || waiting) schedule();
  }

  async function install() {
    if (!eligible || busy) return;
    const version = candidate;
    if (!await confirmAction('Install hrrdarr ' + version + '? The service will pause both libraries, back up the database and restart. You may need to sign in again.')) return;
    previous = last;
    waiting = version;
    deadline = 0;
    busy = true;
    const result = await installRelease(version);
    if (!mounted) return;
    busy = false;
    if (!result.ok && result.status && result.status < 500) {
      waiting = '';
      needsCheck = true;
      error = result.status === 409
        ? 'This release is no longer applicable. Check for updates again.'
        : 'Installation was declined. Check for updates again.';
      return;
    }
    // Never replay an installation after a timeout or a dropped connection.
    unconfirmed = !result.ok || result.data !== true;
    reconnecting = unconfirmed;
    schedule();
  }

  onMount(() => {
    mounted = true;
    void load();
    return () => { mounted = false; window.clearTimeout(timer); };
  });
</script>

<button disabled={busy} onclick={() => load()}>{tr("Refresh updates")}</button>
{#if error}<p role="alert">{tr(error)}</p>{/if}
{#if status}
  <h2>{tr("Running hrrdarr")} {status.version}</h2>
{:else if !error}
  <p role="status">{tr("Loading release checks…")}</p>
{/if}
{#if report}
  <h2>{tr("Signed release checks")}</h2>
  {#if report.unsupported}
    <p>{report.unsupported}</p>
  {:else}
    <p>Channel {report.channel} · {report.target} {tr("· Checks run at startup and every six hours. Installation requires confirmation.")}</p>
    <button disabled={busy || report.checking || !!waiting} onclick={() => load(true)}>{tr("Check for updates")}</button>
    <p role="status">
      {#if checking || report.checking}{tr("Checking the signed manifest and both artifacts…")}
      {:else if newest}{describe(newest.result)}
      {:else}{tr("Waiting for the first check.")}{/if}
    </p>
    {#if newest?.result.state === 'available'}
      <ReleaseChangelog version={newest.result.version} changes={newest.result.changes} />
    {/if}
    {#if report.history.length}
      <details>
        <summary>{tr("Recent checks since startup (")}{report.history.length})</summary>
        <ol>
          {#each report.history as check}
            <li>
              <time datetime={new Date(check.checked_at * 1000).toISOString()}>{stamp(check.checked_at)}</time>
              · {check.manual ? tr('Manual') : tr('Scheduled')} · {describe(check.result)}
              {#if check.result.state === 'available' && check.result.changes}
                <ReleaseChangelog version={check.result.version} changes={check.result.changes} compact />
              {/if}
            </li>
          {/each}
        </ol>
      </details>
    {/if}
  {/if}

  <h2>{tr("Installation")}</h2>
  {#if waiting}
    <p role="status">
      {#if unconfirmed}{tr("No confirmation received for")} {waiting}{tr(". Checking installation status.")}
      {:else}{tr("Installation of")} {waiting} {tr("is pending.")}{/if}
      {#if reconnecting}{tr("Reconnecting to hrrdarr after a service interruption.")}
      {:else if last?.state === 'pending'}{last.message}
      {:else}{tr("Waiting for the service to report progress.")}{/if}
    </p>
  {:else}
    {#if last}
      <p role={last.state === 'failed' ? 'alert' : 'status'}>{outcome(last)} {last.message}</p>
    {/if}
    {#if unavailable !== null}
      <p role="status">{tr("Updates are managed by the operator. In-app installation is unavailable.")} {report.unsupported ? '' : unavailable ?? ''}</p>
    {:else if !canManageProcess()}
      <p>{tr("Sign in as an administrator to install updates.")}</p>
    {:else if eligible}
      <button disabled={busy} onclick={install}>{tr("Install hrrdarr")} {candidate}</button>
    {:else if needsCheck && !error}
      <p>{tr("Check for updates again before retrying installation.")}</p>
    {:else if !last && !error}
      <p>{tr("No verified update is ready to install.")}</p>
    {/if}
  {/if}
  {#if report.installations?.length}
    <details>
      <summary>{tr("Installation history (")}{report.installations.length})</summary>
      <ol>
        {#each report.installations as entry}
          <li>{stamp(entry.at)} · {outcome(entry)} {entry.message}</li>
        {/each}
      </ol>
    </details>
  {/if}
{/if}
<a href={hashFor('update-logs')}>{tr("View update logs")}</a>
{#if status}
  <h2>{tr("Observed at startup")}</h2>
  <p>{tr("These timestamps show when each version started.")}</p>
  {#if status.observations.length}
    <ul>{#each status.observations as item}<li>{stamp(item.observed_at)} · hrrdarr {item.version}</li>{/each}</ul>
  {:else}<p>{tr("No recorded startup versions.")}</p>{/if}
{/if}
