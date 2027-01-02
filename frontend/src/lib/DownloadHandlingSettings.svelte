<script lang="ts">
  import { confirmAction } from './confirm-dialog.ts';
  import { onMount, untrack } from 'svelte';
  import { useTranslation } from './i18n';
  import { refreshProblem } from './queue-refresh';
  import { formatSeconds } from './instant';
  import DownloadProcessingPanel from './DownloadProcessingPanel.svelte';
  import DownloadCommandsSection from './DownloadCommandsSection.svelte';
  import type {
    ApiPage,
    Command,
    CommandStatus,
    CompletedDownloadHandling,
    MediaDomain,
    ProcessingPolicy,
    Provider,
    RefreshSchedule,
    RefreshTarget,
  } from './api.generated';
  import type { SettingsWriteState } from './api';
  import { isDownloadClient } from './provider-draft';
  import { formatPageRange } from './pagination';
  import { providerLabel } from './target-label';
  import {
    cancelCommand,
    createCommand,
    deleteCommand,
    deleteRefreshSchedule,
    getCommand,
    getProvider,
    inheritRefreshSchedule,
    listCommands,
    listProviders,
    readDownloadHandling,
    saveCompletedDownloadHandling,
    saveRefreshSchedule,
  } from './api';

  const tr = useTranslation();

  let {
    active = true,
    relatedWrite = 'idle',
    providerVersion = 0,
    onwrite = () => {},
    request = null,
    onnavigate = () => {},
  }: {
    request?: { domain: MediaDomain; nonce: number } | null;
    onnavigate?: (nonce: number, accepted: boolean) => void;
    active?: boolean;
    relatedWrite?: SettingsWriteState;
    providerVersion?: number;
    onwrite?: (state: SettingsWriteState) => void;
  } = $props();

  let settings = $state<Partial<Record<MediaDomain, CompletedDownloadHandling>>>({});
  let policies = $state<Partial<Record<MediaDomain, ProcessingPolicy>>>({});
  let master = $state<CompletedDownloadHandling | null>(null);
  let masterEnabled = $state(true);
  let masterDirty = $state(false);
  let masterStale = $state(false);
  let scheduleStale = $state(false);
  let scheduleProviderRevision = $state<number | null>(null);
  let childWrite = $state<SettingsWriteState>('idle');
  let childDirty = $state(false);
  let providerMissing = $state(false);

  let commands = $state<ApiPage<Command> | null>(null);
  let selectedCommand = $state<Command | null>(null);
  let providers = $state<ApiPage<Provider> | null>(null);
  let provider = $state<Provider | null>(null);
  let mediaFilter = $state('');
  let statusFilter = $state('');
  let commandOffset = $state(0);
  let media = $state<MediaDomain>('tv');
  let schedules = $state<RefreshSchedule[]>([]);
  let scheduleRevision = $state<number | null>(null);
  let scheduleReady = $state(false);
  let scheduleEnabled = $state(false);
  let interval = $state(300);
  let scheduleDirty = $state(false);
  let writeReadback = $state(false);
  let reading = $state(false);
  let mutating = $state(false);
  let uncertain = $state(false);
  let error = $state('');
  let readError = $state('');
  let notice = $state('');
  let confirmDelete = $state<'command' | 'schedule' | null>(null);
  let navigationSeen = $state<number | null>(null);
  let navigationNotice = $state('');

  const locked = $derived(mutating || writeReadback || uncertain || relatedWrite !== 'idle' || childWrite !== 'idle');
  let alive = true;
  let version = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let settingsRead = false;
  let seenProviderVersion = -1;

  $effect(() => onwrite(mutating || writeReadback ? 'busy' : uncertain ? 'uncertain' : childWrite));
  $effect(() => {
    const next = providerVersion;
    const shown = active;
    untrack(() => {
      if (next !== seenProviderVersion) {
        seenProviderVersion = next;
        ++version;
      }
      if (shown) void read();
      else clearTimeout(timer);
    });
  });

  const target: RefreshTarget | null = $derived.by(() => (provider ? { provider_id: provider.id, media_type: media } : null));
  const currentSchedule = $derived.by(() =>
    schedules.find(item => item.target.provider_id === provider?.id && item.target.media_type === media),
  );
  const canRefresh = $derived.by(
    () => !!provider && !providerMissing && provider.enabled && isDownloadClient(provider) && !!provider.settings[media],
  );
  const commandTarget = (command: Command | RefreshSchedule) =>
    `${providerLabel(command.provider_name, 'client')} · ${command.target.media_type === 'tv' ? 'TV' : 'Movies'}`;
  const date = (seconds: number | null) => (seconds === null ? 'Not recorded' : formatSeconds(seconds));

  async function keepDrafts() {
    return (
      !locked &&
      (!(masterDirty || scheduleDirty || childDirty) ||
        await confirmAction('Discard unsaved completed-download and schedule changes for this selection?'))
    );
  }
  function masterBaseline() {
    master = settings[media] ?? null;
    if (master) masterEnabled = master.enabled;
    masterDirty = false;
    masterStale = false;
  }
  function schedulePoll() {
    clearTimeout(timer);
    if (alive && active && !document.hidden) timer = setTimeout(() => void read(), 5000);
  }
  function editSchedule() {
    scheduleRevision = currentSchedule?.revision ?? null;
    scheduleEnabled = currentSchedule?.requested_enabled ?? currentSchedule?.enabled ?? false;
    interval = currentSchedule?.interval_seconds ?? 300;
    scheduleDirty = false;
    scheduleStale = false;
    scheduleProviderRevision = provider?.revision ?? null;
    scheduleReady = true;
    confirmDelete = null;
  }

  async function reloadSettings() {
    if (mutating || reading || relatedWrite === 'busy' || childWrite === 'busy') return false;
    if (
      (masterDirty || scheduleDirty) &&
      !await confirmAction('Replace unsaved domain and schedule settings with saved values?')
    ) {
      return false;
    }
    return read(true, true);
  }

  async function saveMaster() {
    if (locked || reading || !master || masterStale) return;
    mutating = true;
    clearTimeout(timer);
    error = '';
    notice = '';
    const result = await saveCompletedDownloadHandling(media, { enabled: masterEnabled, revision: master.revision });
    mutating = false;
    if (!alive) return;
    if (result.ok) {
      master = result.data;
      settings = { ...settings, [media]: result.data };
      masterDirty = false;
      notice = 'Completed-download domain setting saved.';
      writeReadback = true;
      if (!(await read(false, false))) {
        uncertain = true;
        error = 'Write accepted; related readback failed. Reload download handling settings.';
      }
      writeReadback = false;
    } else {
      error = `${result.error}${result.code ? ` (${result.code})` : ''}`;
      uncertain = result.status === undefined || result.status >= 500;
      masterStale = result.status === 409;
      schedulePoll();
    }
  }

  async function read(reconcile = false, resetSchedule = false, owned = false) {
    settingsRead = false;
    if (!alive || !active || document.hidden || reading || mutating) return false;
    if (relatedWrite === 'busy' || (childWrite === 'busy' && !owned)) {
      schedulePoll();
      return false;
    }
    const token = version;
    reading = true;
    clearTimeout(timer);
    readError = '';
    let failed = false;
    const history = await listCommands({
      limit: 25,
      offset: commandOffset,
      ...(mediaFilter ? { media_type: mediaFilter as MediaDomain } : {}),
      ...(statusFilter ? { status: statusFilter as CommandStatus } : {}),
    });
    if (!alive || token !== version || document.hidden) {
      reading = false;
      schedulePoll();
      return false;
    }
    if (history.ok) commands = history.data;
    else {
      readError = history.error;
      failed = true;
    }
    const [saved, available] = await Promise.all([readDownloadHandling(provider?.id), listProviders(providers?.offset ?? 0)]);
    if (!alive || token !== version || document.hidden) {
      reading = false;
      schedulePoll();
      return false;
    }
    if (available.ok) providers = available.data;
    else {
      readError += ` ${available.error}`;
      failed = true;
    }
    if (saved.ok) {
      settingsRead = true;
      settings = saved.data.settings;
      schedules = saved.data.schedules;
      policies = saved.data.policies;
      if (provider) {
        providerMissing = saved.data.provider === null;
        if (saved.data.provider) provider = saved.data.provider;
      }
      if (masterDirty || masterStale || uncertain) {
        if (master && master.revision !== settings[media]?.revision) masterStale = true;
      } else {
        masterBaseline();
      }
      if (scheduleDirty || scheduleStale || uncertain) {
        if (scheduleRevision !== (currentSchedule?.revision ?? null) || scheduleProviderRevision !== provider?.revision) {
          scheduleStale = true;
        }
      } else if (provider) {
        editSchedule();
      }
    } else {
      readError += ` ${saved.error}`;
      failed = true;
    }
    if (selectedCommand) {
      const detail = await getCommand(selectedCommand.id);
      if (!alive || token !== version || document.hidden) {
        reading = false;
        schedulePoll();
        return false;
      }
      if (detail.ok) selectedCommand = detail.data;
      else if (detail.status === 404) selectedCommand = null;
      else {
        readError += ` ${detail.error}`;
        failed = true;
      }
    }
    if (resetSchedule && saved.ok) {
      masterBaseline();
      if (provider) editSchedule();
    }
    reading = false;
    if (reconcile && !failed) {
      uncertain = false;
      error = '';
      notice = 'Readback complete. Inspect the recorded state before issuing another request.';
    }
    schedulePoll();
    return !failed;
  }

  async function loadProviders(offset = 0) {
    if (reading || mutating) return;
    const token = ++version;
    reading = true;
    clearTimeout(timer);
    const result = await listProviders(offset);
    if (!alive || token !== version || document.hidden) {
      reading = false;
      return;
    }
    reading = false;
    if (result.ok) providers = result.data;
    else readError = result.error;
    schedulePoll();
  }

  async function chooseProvider(id: string, domain: MediaDomain = media) {
    if (reading || !await keepDrafts()) return;
    const token = ++version;
    reading = true;
    clearTimeout(timer);
    const result = await getProvider(id);
    if (!alive || token !== version || document.hidden) {
      reading = false;
      return;
    }
    reading = false;
    error = '';
    notice = '';
    confirmDelete = null;
    scheduleReady = false;
    if (result.ok) {
      policies = {};
      provider = result.data;
      providerMissing = false;
      media = domain;
      masterDirty = false;
      masterStale = false;
      scheduleDirty = false;
      scheduleStale = false;
      childDirty = false;
      await read(false, true);
    } else {
      readError = result.error;
      schedulePoll();
    }
  }

  async function changeScope(next: MediaDomain): Promise<'declined' | 'failed' | 'opened'> {
    if (reading || !await keepDrafts()) return 'declined';
    media = next;
    masterDirty = false;
    masterStale = false;
    scheduleDirty = false;
    scheduleStale = false;
    childDirty = false;
    ++version;
    scheduleReady = false;
    confirmDelete = null;
    await read(false, true);
    if (settingsRead) return 'opened';
    master = null;
    return 'failed';
  }

  $effect(() => {
    const next = request;
    const shown = active;
    const busy = reading || mutating || writeReadback || relatedWrite === 'busy' || childWrite === 'busy';
    const blocked = uncertain || relatedWrite === 'uncertain' || childWrite === 'uncertain';
    if (!shown || !next || next.nonce === navigationSeen) return;
    if (busy) {
      navigationNotice = `Waiting to open ${next.domain} completed-download settings until current work finishes.`;
      return;
    }
    navigationSeen = next.nonce;
    untrack(() => {
      if (blocked) {
        navigationNotice = 'Settings navigation refused: resolve the unknown write outcome, then request navigation again.';
        onnavigate(next.nonce, false);
        return;
      }
      void changeScope(next.domain).then(outcome => {
        navigationNotice =
          outcome === 'opened'
            ? `Opened ${next.domain} completed-download settings.`
            : outcome === 'failed'
              ? `Switched to ${next.domain} completed-download settings, but readback failed. Reload download handling settings before editing.`
              : 'Settings navigation declined; previous domain and drafts retained.';
        onnavigate(next.nonce, outcome === 'opened');
        if (outcome !== 'declined' && active) document.getElementById('cdh-heading')?.focus();
      });
    });
  });

  async function filters() {
    ++version;
    commandOffset = 0;
    selectedCommand = null;
    confirmDelete = null;
    await read();
  }
  async function inspect(command: Command) {
    if (reading || mutating) return;
    selectedCommand = command;
    confirmDelete = null;
    await read();
  }

  async function mutate(
    action: 'refresh' | 'cancel' | 'deleteCommand' | 'saveSchedule' | 'deleteSchedule' | 'inheritSchedule',
  ) {
    if (reading || locked) return;
    if (action === 'refresh' && (!target || !provider || !canRefresh)) return;
    if ((action === 'cancel' || action === 'deleteCommand') && !selectedCommand) return;
    if (
      (action === 'saveSchedule' || action === 'deleteSchedule' || action === 'inheritSchedule') &&
      (!target || !provider || !scheduleReady || scheduleStale || providerMissing)
    ) {
      return;
    }
    if (
      action === 'inheritSchedule' &&
      scheduleDirty &&
      !await confirmAction('Replace this schedule draft with the automatic 60-second schedule?')
    ) {
      return;
    }
    const token = version;
    mutating = true;
    clearTimeout(timer);
    error = '';
    notice = '';
    const result =
      action === 'refresh'
        ? await createCommand({
            name: 'refresh_downloads',
            target: target!,
            provider_revision: provider!.revision,
            priority: 'normal',
          })
        : action === 'cancel'
          ? await cancelCommand(selectedCommand!.id)
          : action === 'deleteCommand'
            ? await deleteCommand(selectedCommand!.id)
            : action === 'saveSchedule'
              ? await saveRefreshSchedule({
                  target: target!,
                  revision: scheduleRevision,
                  provider_revision: scheduleProviderRevision!,
                  enabled: scheduleEnabled,
                  interval_seconds: interval,
                })
              : action === 'inheritSchedule'
                ? await inheritRefreshSchedule({
                    target: target!,
                    revision: scheduleRevision,
                    provider_revision: scheduleProviderRevision!,
                  })
                : await deleteRefreshSchedule({ target: target!, revision: scheduleRevision! });
    if (!alive || token !== version) {
      mutating = false;
      return;
    }
    mutating = false;
    confirmDelete = null;
    if (!result.ok) {
      error = `${result.error}${result.code ? ` (${result.code})` : ''}`;
      uncertain = result.status === undefined || result.status >= 500;
      if (uncertain) {
        error += ' The request may have committed. Reload download handling settings to inspect saved state before another action.';
        mediaFilter = '';
        statusFilter = '';
        commandOffset = 0;
      }
      if (action === 'saveSchedule' || action === 'deleteSchedule' || action === 'inheritSchedule') scheduleReady = false;
      if (result.status === 409) scheduleStale = true;
    } else {
      notice =
        action === 'refresh'
          ? 'Refresh command accepted. Enabled import policies can process confirmed completed downloads.'
          : action === 'cancel'
            ? 'Command cancellation recorded. No download was cancelled.'
            : action === 'deleteCommand'
              ? 'Terminal command history deleted. Downloads and media were not deleted.'
              : action === 'saveSchedule'
                ? 'Refresh schedule saved.'
                : action === 'inheritSchedule'
                  ? 'Automatic schedule restored.'
                  : 'Automatic observation suppressed. Existing imports remain.';
      if (action === 'refresh' || action === 'cancel') selectedCommand = result.data as Command;
      if (action === 'deleteCommand') selectedCommand = null;
      if (action === 'saveSchedule' || action === 'inheritSchedule') {
        const updated = result.data as RefreshSchedule;
        scheduleRevision = updated.revision;
        scheduleDirty = false;
      }
      if (action === 'deleteSchedule') {
        scheduleRevision = null;
        scheduleReady = false;
        scheduleDirty = false;
      }
    }
    if (result.ok) {
      writeReadback = true;
      if (!(await read(false, false))) {
        uncertain = true;
        error = 'Write accepted; related settings readback failed. Reload download handling settings.';
      }
      writeReadback = false;
    } else {
      schedulePoll();
    }
  }

  onMount(() => {
    alive = true;
    void loadProviders().then(() => read());
    const visibility = () => {
      clearTimeout(timer);
      if (!document.hidden && active) void read();
    };
    document.addEventListener('visibilitychange', visibility);
    return () => {
      alive = false;
      ++version;
      clearTimeout(timer);
      document.removeEventListener('visibilitychange', visibility);
    };
  });
</script>

<svelte:window
  onbeforeunload={event => {
    if (masterDirty || scheduleDirty || childDirty || mutating || uncertain || childWrite !== 'idle') {
      event.preventDefault();
      event.returnValue = '';
    }
  }}
/>

<section
  class="download-handling"
  aria-labelledby="download-handling-heading"
  aria-busy={reading || mutating || writeReadback || childWrite === 'busy' || relatedWrite === 'busy'}
>
  <div class="heading">
    <div>
      <h2 id="download-handling-heading">{tr('Download client handling and refresh settings')}</h2>
      <p>{tr('Completed-download handling, per-client import policies, refresh schedules, and refresh command history.')}</p>
    </div>
    <button type="button" disabled={reading || mutating} onclick={reloadSettings}>{tr('Reload download handling')}</button>
  </div>
  {#if relatedWrite !== 'idle'}
    <p role="alert">{tr('Provider changes have a pending or unknown outcome. Resolve them before another download-handling write.')}</p>
  {/if}
  {#if uncertain}
    <p role="alert">{tr('The request may have committed. Related writes remain blocked until a complete readback. Reload download handling to inspect saved settings.')}</p>
  {/if}
  {#if providerMissing}
    <p role="alert">{tr('Selected provider was removed. Retained drafts cannot be saved; select another provider after reviewing them.')}</p>
  {/if}
  {#if navigationNotice}<p role="status">{navigationNotice}</p>{/if}
  {#if reading}<p role="status">{tr('Reading download handling settings…')}</p>{/if}
  {#if mutating}<p role="status">{tr('Saving request…')}</p>{/if}
  {#if error}<p class="error" role="alert">{tr(error)}</p>{/if}
  {#if readError}<p class="error" role="alert">{readError}</p>{/if}
  {#if notice}<p role="status">{tr(notice)}</p>{/if}

  <section class="surface" aria-labelledby="cdh-heading">
    <h3 id="cdh-heading" tabindex="-1">{tr('Completed-download handling')}</h3>
    <label>
      {tr('Completed-download media')}
      <select
        value={media}
        disabled={reading || locked}
        onchange={event => {
          const el = event.currentTarget;
          void changeScope(el.value as MediaDomain).then(() => (el.value = media));
        }}
      >
        <option value="tv">{tr('TV')}</option>
        <option value="movies">{tr('Movies')}</option>
      </select>
    </label>
    {#if settings[media]}
      {@const current = settings[media]!}
      <p>
        {current.defined ? tr('Explicitly defined') : tr('Default setting (not explicitly defined)')}.
        {current.locally_edited ? tr('Native choice saved.') : tr('No native edit recorded.')}
        {tr('Desired domain imports:')} {current.enabled ? 'on' : 'off'}.
      </p>
      <p>{current.effective_scopes} {tr('effective import scopes;')} {current.observation_disabled_scopes} {tr('with automatic observation disabled.')}</p>
      {#if current.reconciliation_pending}
        <p role="alert">
          {tr('Automatic coverage incomplete:')}
          {current.reconciliation_reason === 'schedule_limit' ? 'refresh schedule capacity reached.' : 'reconciliation pending.'}
          {tr('Existing valid explicit work may continue.')}
        </p>
      {/if}
    {/if}
    {#if masterStale}<p role="alert">{tr('Domain setting changed. Your draft is retained; reload download handling before saving.')}</p>{/if}
    <form onsubmit={event => { event.preventDefault(); void saveMaster(); }}>
      <fieldset disabled={!master || reading || locked || masterStale}>
        <legend>{media === 'tv' ? tr('TV') : tr('Movie')} default import handling</legend>
        <label class="check">
          <input type="checkbox" bind:checked={masterEnabled} onchange={() => (masterDirty = true)} />
          {tr('Enable completed-download handling')}
        </label>
        <p>{tr('Applies to confirmed owned submissions. Disabling stops new imports; already-linked operations retain recovery. Saving also records an explicit native choice.')}</p>
        <button aria-keyshortcuts="Control+s Meta+s">{tr('Save completed-download handling')}</button>
        {#if masterDirty}<p>{tr('Unsaved domain changes.')}</p>{/if}
      </fieldset>
    </form>
  </section>

  <section class="surface" aria-labelledby="refresh-heading">
    <h3 id="refresh-heading">{tr('Download refresh')}</h3>
    <div class="controls">
      <label>
        {tr('Download client')}
        <select
          value={provider?.id ?? ''}
          disabled={reading || locked}
          onchange={event => {
            const el = event.currentTarget;
            if (el.value) void chooseProvider(el.value).then(() => (el.value = provider?.id ?? ''));
            else el.value = provider?.id ?? '';
          }}
        >
          <option value="">{tr('Select a download client')}</option>
          {#if provider && !providers?.items.some(item => item.id === provider?.id)}
            <option value={provider.id}>{provider.name}</option>
          {/if}
          {#each providers?.items.filter(isDownloadClient) ?? [] as item (item.id)}
            <option value={item.id}>{item.name}{item.enabled ? '' : ' (disabled)'}</option>
          {/each}
        </select>
      </label>
      <label>
        {tr('Refresh media')}
        <select
          value={media}
          disabled={reading || locked}
          onchange={event => {
            const el = event.currentTarget;
            void changeScope(el.value as MediaDomain).then(() => (el.value = media));
          }}
        >
          <option value="tv">{tr('TV')}</option>
          <option value="movies">{tr('Movies')}</option>
        </select>
      </label>
    </div>
    {#if providers && (providers.total > providers.limit || providers.offset)}
      <div class="actions">
        <button type="button" disabled={reading || mutating || providers.offset === 0} onclick={() => loadProviders(Math.max(0, providers!.offset - 25))}>{tr('Previous clients')}</button>
        <button type="button" disabled={reading || mutating || providers.offset + providers.limit >= providers.total} onclick={() => loadProviders(providers!.offset + providers!.limit)}>{tr('Next clients')}</button>
        <span>{tr('Providers')} {formatPageRange(providers.offset, providers.items.length > 0 ? providers.limit : 0, providers.total)}{tr('; only download clients shown.')}</span>
      </div>
    {/if}
    {#if provider}
      <p>
        {tr('Provider revision')} {provider.revision}; {provider.enabled ? 'enabled' : 'disabled'}.
        {provider.settings[media] ? `${media} scope configured.` : `${media} scope is not configured.`}
      </p>
    {/if}
    <button type="button" class="primary" disabled={reading || locked || !canRefresh} onclick={() => mutate('refresh')}>
      {tr('Refresh downloads')}
    </button>
  </section>

  {#if provider}
    {#key `${provider.id}:${media}`}
      <DownloadProcessingPanel
        {provider}
        {media}
        {active}
        currentPolicy={policies[media] ?? null}
        relatedWrite={reading || mutating || writeReadback ? 'busy' : uncertain ? 'uncertain' : relatedWrite}
        onreload={() => read(true, false, true)}
        onwrite={state => (childWrite = state)}
        ondirty={value => (childDirty = value)}
      />
    {/key}
  {/if}

  <section class="surface" aria-labelledby="schedule-heading">
    <h3 id="schedule-heading">{tr('Refresh schedules')}</h3>
    <p>{tr('Enabled schedules become due immediately. Last accepted run records command admission, not download-refresh success.')}</p>
    <ul>
      {#each schedules as item (`${item.target.provider_id}:${item.target.media_type}`)}
        <li>
          <button type="button" disabled={reading || locked} onclick={() => chooseProvider(item.target.provider_id, item.target.media_type)}>
            {commandTarget(item)}
          </button>
          <small>{item.target.provider_id}</small>
          {item.intent === 'inherited' ? tr('Automatic (inherits import policy)') : `Explicitly ${item.requested_enabled ? 'on' : 'off'}`}{tr('; effective observation')}
          {item.enabled ? 'enabled' : 'disabled'}{tr(', revision')} {item.revision}{tr(', provider revision')} {item.provider_revision}{tr('; next due')}
          {date(item.next_run_at)}{tr('; last accepted run')} {date(item.last_run_at)}{item.error_code ? `; ${refreshProblem(item.error_code)} (${item.error_code})` : ''}
        </li>
      {:else}
        <li>{tr('No saved schedules.')}</li>
      {/each}
    </ul>
    {#if provider}
      <button type="button" disabled={reading || locked} onclick={reloadSettings}>{tr('Reload schedule settings')}</button>
      <form onsubmit={event => { event.preventDefault(); void mutate('saveSchedule'); }} oninput={() => (scheduleDirty = true)}>
        <fieldset disabled={reading || locked || !scheduleReady || scheduleStale || providerMissing}>
          <legend>{media} {tr('schedule for')} {provider.name}</legend>
          <p>{scheduleRevision === null ? tr('New schedule (no saved revision).') : `Editing schedule revision ${scheduleRevision}.`}{scheduleDirty ? ' Unsaved changes.' : ''}</p>
          {#if currentSchedule?.intent === 'inherited'}
            <p>{tr('This schedule is automatic and follows the import policy. Saving records an explicit choice that no longer follows it; use the automatic schedule button to return.')}</p>
          {/if}
          <label class="check"><input type="checkbox" bind:checked={scheduleEnabled} />{tr('Request automatic observation')}</label>
          <label>{tr('Interval seconds')}<input type="number" bind:value={interval} required min="60" max="86400" step="1" /></label>
          <button aria-keyshortcuts="Control+s Meta+s" disabled={!provider.settings[media] || (scheduleEnabled && !provider.enabled)}>{tr('Save refresh schedule')}</button>
        </fieldset>
      </form>
      {#if scheduleStale}<p role="alert">{tr('Schedule or provider changed. Your draft is retained; reload settings before saving.')}</p>{/if}
      {#if policies[media]?.observation_suppressed}<p>{tr('Automatic observation suppressed by schedule deletion.')}</p>{/if}
      <button type="button" disabled={reading || locked || !scheduleReady || scheduleStale || providerMissing || !provider.settings[media]} onclick={() => mutate('inheritSchedule')}>
        {tr('Use automatic schedule (60 seconds)')}
      </button>
      {#if scheduleRevision !== null}
        <button type="button" disabled={reading || locked || !scheduleReady || scheduleStale || providerMissing} onclick={() => (confirmDelete = 'schedule')}>
          {tr('Delete schedule')}
        </button>
      {/if}
    {/if}
    {#if confirmDelete === 'schedule'}
      <div class="confirmation">
        <p>Delete the {media} {tr('refresh schedule for')} {provider?.name}{tr('? This suppresses future automatic observation until you explicitly save or restore an automatic schedule. Existing commands, snapshots and import recovery remain.')}</p>
        <button type="button" disabled={reading || locked} onclick={() => mutate('deleteSchedule')}>{tr('Confirm delete schedule')}</button>
        <button type="button" onclick={() => (confirmDelete = null)}>{tr('Keep schedule')}</button>
      </div>
    {/if}
  </section>

  <DownloadCommandsSection
    {commands}
    {selectedCommand}
    bind:mediaFilter
    bind:statusFilter
    bind:commandOffset
    bind:confirmDelete
    {reading}
    {mutating}
    {locked}
    onfilters={filters}
    onread={() => { void read(); }}
    oninspect={inspect}
    oncancel={() => mutate('cancel')}
    ondelete={() => mutate('deleteCommand')}
  />
</section>

<style>
  .download-handling { margin-top: 1.5rem; }
  .heading { display: flex; justify-content: space-between; align-items: start; gap: 1rem; }
  .surface { background: var(--panel, white); border: 1px solid var(--line, #cbd5de); padding: 1.25rem; margin: 1rem 0; }
  .surface h3 { margin-top: 0; }
  .controls { display: flex; flex-wrap: wrap; gap: 1rem; margin-bottom: 1rem; }
  .controls label { min-width: 180px; flex: 1; }
  small { display: block; overflow-wrap: anywhere; color: var(--muted, #596b7b); }
  fieldset { display: grid; gap: .8rem; border: 1px solid var(--line, #cbd5de); padding: 1rem; min-width: 0; }
  .check { display: flex; gap: .6rem; align-items: center; }
  .check input { width: auto; }
  li { margin: .7rem 0; overflow-wrap: anywhere; }
  .confirmation { padding: 1rem; border-left: 3px solid var(--danger, #a12637); background: var(--danger-soft, #fff0f2); margin-top: 1rem; }
  :global(html[data-theme="dark"]) .confirmation { background: #3b1c22; }
  .actions { margin-top: 1rem; }
  .confirmation button { margin-right: .5rem; }
  @media (max-width: 700px) {
    .heading { flex-wrap: wrap; }
    .surface { padding: 1rem; }
    .controls { display: block; }
    .controls label { margin-bottom: .7rem; }
  }
</style>
