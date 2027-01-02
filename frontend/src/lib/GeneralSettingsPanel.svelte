<script lang="ts">
  import { useTranslation } from './i18n';
  import AccountForm from './AccountForm.svelte';
  import ApplicationKeys from './ApplicationKeys.svelte';
  import HostPreferencesEditor from './HostPreferencesEditor.svelte';
  import {onMount} from 'svelte';
  import {canManageProcess,getHostSettings} from './api';
  import {describeHostResult,type GeneralSettingsState,type HostListView} from './general-settings';

  const tr = useTranslation();
  const { showKeys = false, account }: { showKeys?: boolean; account?: { username: string; session: boolean; renamed: (username: string) => void; logoutEverywhere: () => void; signIn?: () => void } } = $props();
  let model=$state<GeneralSettingsState|null>(null),loading=$state(false);
  const editable=$derived(model?.kind==='ready' && model.view.supportsPreferences && canManageProcess());
  let alive=true,epoch=0;
  async function load(){
    if(loading)return;
    loading=true;const version=++epoch;
    const result=await getHostSettings();
    if(!alive||version!==epoch)return;
    model=describeHostResult(result);loading=false;
  }
  onMount(()=>{void load();return()=>{alive=false;++epoch;};});
</script>
{#snippet list(title:string,item:HostListView)}
  <section aria-label={tr(title)}>
    <h2>{tr(title)}</h2>
    <p>{item.summary}</p>
    {#if item.entries.length}<ul>{#each item.entries as entry (entry)}<li><code>{entry}</code></li>{/each}</ul>{:else}<p><em>{tr("None configured.")}</em></p>{/if}
    <p>{tr("Source:")} {item.source}</p>
  </section>
{/snippet}
<section class="general-settings" aria-label={tr("General settings")} aria-busy={loading}>
  {#if !editable}
    {#if model?.kind==='ready'}<p>{tr("The host configuration is read-only. Change deployment settings on the server.")}</p>{/if}
    <button type="button" disabled={loading} onclick={()=>void load()}>{tr(model ? 'Reload host settings' : 'Load host settings')}</button>
  {/if}
  {#if loading}<p role="status">{tr("Loading host settings…")}</p>{/if}
  {#if model?.kind==='error'}
    <p role="alert">{tr("Could not load host settings:")} {model.message}</p>
    <p>{tr("No settings are shown because none were verified. Use the reload button to retry.")}</p>
  {:else if model?.kind==='ready'}
    {@const view=model.view}
    <section aria-label={tr("Authentication")}><h2>{tr("Authentication")}</h2><p>{view.authentication}</p>
      <dl class="auth-summary">
        <dt>{tr("Active method")}</dt><dd><code>{view.authMethod}</code></dd>
        <dt>{tr("Requirement")}</dt><dd>{view.authRequired === 'disabled_for_local_addresses' ? tr('Disabled for local addresses') : tr('Enabled for all addresses')}</dd>
        {#if view.oidc}
          <dt>{tr("OIDC provider")}</dt>
          <dd>
            {#if view.oidc.configured}
              {tr("Configured")} ({view.oidc.issuer ?? tr('unknown issuer')}) · {tr("Client ID")} <code>{view.oidc.client_id ?? ''}</code> · {tr("Client secret")} {view.oidc.secret_configured ? tr('set') : tr('missing')}
            {:else}
              {tr("Not configured")}
            {/if}
          </dd>
        {/if}
      </dl>
      {#if account && account.session && !view.external && canManageProcess()}<AccountForm username={account.username} renamed={account.renamed} logoutEverywhere={account.logoutEverywhere} />{/if}
      {#if account && !account.session && account.signIn && !view.external && canManageProcess()}
        <p>{tr("Sign in with the administrator password to change the account or sign out sessions.")}</p>
        <button type="button" onclick={account.signIn}>{tr("Sign in")}</button>
      {/if}
    </section>
    {#if showKeys && view.supportsKeys}<ApplicationKeys />{/if}
    {#if editable}
      <HostPreferencesEditor bound={view.bind.bound} activeHosts={view.allowedHosts.entries} oidc={view.oidc} />
    {:else}
    <section aria-label={tr("Bind address")}>
      <h2>{tr("Bind address")}</h2>
      <dl>
        <dt>{tr("Configured")}</dt><dd><code>{view.bind.configured}</code></dd>
        <dt>{tr("Bound")}</dt><dd><code>{view.bind.bound}</code></dd>
        <dt>{tr("Source")}</dt><dd>{view.bind.source}</dd>
      </dl>
      <p>{view.bind.note}</p>
    </section>
    {@render list('Allowed hosts',view.allowedHosts)}
    {@render list('Trusted networks',view.trustedNetworks)}
    <section aria-label={tr("How these settings are managed")}><h2>{tr("Management")}</h2><ul>{#each view.runtime as line (line)}<li>{tr(line)}</li>{/each}</ul></section>
    {/if}
    <section aria-label={tr("Limits")}><h2>{tr("Limits")}</h2><ul>{#each view.limits as line (line)}<li>{tr(line)}</li>{/each}</ul></section>
    {#if !editable}
      <section aria-label={tr("Not available in this build")}><h2>{tr("Not available in this build")}</h2><ul>{#each view.unavailable as line (line)}<li>{tr(line)}</li>{/each}</ul></section>
    {/if}
  {:else if !loading}
    <p role="status">{tr("Host settings have not been loaded.")}</p>
  {/if}
</section>
