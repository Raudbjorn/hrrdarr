<script lang="ts">
  import { useTranslation } from './i18n';
  import { confirmUnload } from './confirmation';
  import { onMount } from 'svelte';
  import { canManageProcess, getHostPreferences, saveHostPreferences } from './api';
  import type { HostPreferences, HostValues } from './api.generated';
  import { HOST_FIELDS, hostFields, hostWriteError, sameHostValues } from './general-settings';

  const tr = useTranslation();

  const { bound, activeHosts }: { bound: string; activeHosts: string[] } = $props();
  const connectivity = ['bind', 'allowed_hosts', 'trusted_networks', 'url_base', 'tls'] as const;
  const sources = { default: 'Built-in default', stored: 'Stored setting', environment: 'Environment override' };
  let saved = $state.raw<HostPreferences>();
  let draft = $state<HostValues>();
  let busy = $state('');
  let blocked = $state(false);
  let error = $state('');
  let notice = $state('');
  let mounted = false;
  const dirty = $derived(saved && draft && !sameHostValues(saved.stored, draft));
  const validation = $derived(dirty && saved && draft
    ? hostWriteError({ revision: saved.revision, stored: draft }, saved) : '');

  function display(key: keyof HostValues, value: string, running = false) {
    // Installed listeners add a local allowlist when the setting is empty.
    if (key === 'allowed_hosts' && !value) return running ? activeHosts.join(', ') : 'Listener address and localhost';
    if (key === 'url_base' && !value) return '/';
    return value || 'None';
  }

  function accept(data: HostPreferences) {
    saved = data;
    draft = { ...data.stored };
    blocked = false;
    error = '';
  }

  async function load() {
    if (busy || (dirty && !window.confirm('Replace this draft with the latest saved host settings?'))) return;
    busy = 'Loading host settings…';
    notice = '';
    const result = await getHostPreferences();
    if (!mounted) return;
    busy = '';
    if (result.ok) accept(result.data);
    else {
      blocked = true;
      error = 'Could not verify saved host settings. Reload to try again.' + (saved ? ' The displayed values may be stale.' : '');
    }
  }

  async function save() {
    if (!canManageProcess() || busy || blocked || !dirty || validation || !saved || !draft) return;
    const input = { revision: saved.revision, stored: { ...draft } };
    const changedAccess = connectivity.some(key =>
      saved!.sources[key] !== 'environment' && input.stored[key] !== saved!.stored[key]);
    if (changedAccess && !window.confirm('Save connection changes? After restart, you may need a different address or proxy to reach this service.')) return;
    busy = 'Saving host settings…';
    notice = error = '';
    const result = await saveHostPreferences(input);
    if (!mounted) return;
    if (result.ok) {
      accept(result.data);
      notice = 'Host settings saved.';
    } else if (result.status === 400) {
      error = 'The server rejected these settings. Check the addresses, proxy requirements and environment overrides.';
    } else if (result.status === 409) {
      blocked = true;
      error = 'Host settings changed in another session. Your draft is retained. Reload host settings before saving again.';
    } else if (result.status && result.status < 500) {
      blocked = true;
      error = 'The server declined the change. Reload host settings before saving again.';
    } else {
      // Never repeat a PUT after a timeout. Only the expected revision and
      // complete stored values can confirm that the proposed state exists.
      busy = 'Checking the saved host settings…';
      const check = await getHostPreferences();
      if (!mounted) return;
      if (check.ok && check.data.revision === input.revision + 1 && sameHostValues(check.data.stored, input.stored)) {
        accept(check.data);
        notice = 'The save reply was lost. The stored host settings match your draft.';
      } else {
        blocked = true;
        error = 'Save outcome unknown. Your draft is retained. Reload host settings before saving again.';
      }
    }
    busy = '';
  }

  onMount(() => {
    mounted = true;
    void load();
    return () => { mounted = false; };
  });
</script>
<svelte:window onbeforeunload={event => confirmUnload(event, !!dirty)} />

<section aria-label={tr("Host preferences")} aria-busy={!!busy}>
  <h2>{tr("Host preferences")}</h2>
  <p>{tr("The listener is bound to")} <code>{bound}</code>{tr(". Environment values override saved choices. Leave a field empty to use its default when no override is set.")}</p>
  {#if saved && draft}
    <p>{tr("Revision")} {saved.revision} · <strong>{saved.restart_required ? tr('Restart required') : tr('No restart required')}</strong></p>
    <p>{tr("Saving does not restart the service. The values below describe the last saved settings and the current environment.")}</p>
    <form onsubmit={event => { event.preventDefault(); void save(); }} autocomplete="off"
      oninput={() => { notice = error = ''; }}>
      {#each hostFields as key}
        {@const field = HOST_FIELDS[key]}
        <div class="preference" role="group" aria-label={field.label}>
          <div>
            <label for={'host-' + key}>{field.label}</label>
            {#if field.options}
              <select id={'host-' + key} aria-describedby={'hint-' + key} disabled={!!busy || blocked} bind:value={draft[key]}>
                <option value="">{tr("Use default")}</option>
                {#each field.options as value}<option value={value}>{value}</option>{/each}
              </select>
            {:else}
              <input id={'host-' + key} aria-describedby={'hint-' + key} disabled={!!busy || blocked}
                maxlength={field.max} spellcheck="false" autocapitalize="none" bind:value={draft[key]} />
            {/if}
            <small id={'hint-' + key} class="muted">{field.hint}</small>
          </div>
          <dl>
            <dt>{tr("Running now")}</dt><dd>{display(key, saved.active[key], true)}</dd>
            <dt>{tr("After restart")}</dt><dd>{display(key, saved.effective[key])}</dd>
            <dt>{tr("Source")}</dt><dd>{sources[saved.sources[key]]}
              {#if saved.sources[key] === 'environment'}<code>HRRDARR_{key.toUpperCase()}</code>{/if}
            </dd>
          </dl>
        </div>
      {/each}
      {#if validation}<p role="alert">{validation}</p>{/if}
      <button class="primary" disabled={!dirty || !!busy || blocked || !!validation}>{tr("Save host settings")}</button>
    </form>
  {/if}
  {#if error}<p role="alert" class="error">{tr(error)}</p>{/if}
  {#if busy || notice}<p role="status">{busy || tr(notice)}</p>{/if}
  <button type="button" disabled={!!busy} onclick={load}>{tr("Reload host settings")}</button>
</section>

<style>
  section { max-width: 60rem; overflow-wrap: anywhere; }
  form { max-width: none; grid-template-columns: minmax(0, 1fr); }
  .preference { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 1rem; border-top: 1px solid var(--line, #cbd5de); padding-top: .8rem; }
  dl { grid-template-columns: 7.5rem 1fr; margin: 0; align-content: start; }
  dd code { display: block; }
  input, select { margin-block: .3rem; }
  @media (max-width: 62rem) {
    .preference { grid-template-columns: minmax(0, 1fr); gap: .5rem; }
  }
</style>
