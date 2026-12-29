<script lang="ts">
  import AccountForm from './AccountForm.svelte';
  import ApplicationKeys from './ApplicationKeys.svelte';
  import HostPreferencesEditor from './HostPreferencesEditor.svelte';
  import {onMount} from 'svelte';
  import {canManageProcess,getHostSettings} from './api';
  import {describeHostResult,type GeneralSettingsState,type HostListView} from './general-settings';
  const { showKeys = false, account }: { showKeys?: boolean; account?: { username: string; renamed: (username: string) => void; logoutEverywhere: () => void } } = $props();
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
  <section aria-label={title}>
    <h2>{title}</h2>
    <p>{item.summary}</p>
    {#if item.entries.length}<ul>{#each item.entries as entry (entry)}<li><code>{entry}</code></li>{/each}</ul>{:else}<p><em>None configured.</em></p>{/if}
    <p>Source: {item.source}</p>
  </section>
{/snippet}
<section class="general-settings" aria-label="General settings" aria-busy={loading}>
  {#if !editable}
    {#if model?.kind==='ready'}<p>The host configuration is read-only. Change deployment settings on the server.</p>{/if}
    <button type="button" disabled={loading} onclick={()=>void load()}>{model?'Reload':'Load'} host settings</button>
  {/if}
  {#if loading}<p role="status">Loading host settings…</p>{/if}
  {#if model?.kind==='error'}
    <p role="alert">Could not load host settings: {model.message}</p>
    <p>No settings are shown because none were verified. Use the reload button to retry.</p>
  {:else if model?.kind==='ready'}
    {@const view=model.view}
    <section aria-label="Authentication"><h2>Authentication</h2><p>{view.authentication}</p>
      {#if account && canManageProcess()}<AccountForm username={account.username} renamed={account.renamed} logoutEverywhere={account.logoutEverywhere} />{/if}
    </section>
    {#if showKeys && view.supportsKeys}<ApplicationKeys />{/if}
    {#if editable}
      <HostPreferencesEditor bound={view.bind.bound} activeHosts={view.allowedHosts.entries} />
    {:else}
    <section aria-label="Bind address">
      <h2>Bind address</h2>
      <dl>
        <dt>Configured</dt><dd><code>{view.bind.configured}</code></dd>
        <dt>Bound</dt><dd><code>{view.bind.bound}</code></dd>
        <dt>Source</dt><dd>{view.bind.source}</dd>
      </dl>
      <p>{view.bind.note}</p>
    </section>
    {@render list('Allowed hosts',view.allowedHosts)}
    {@render list('Trusted networks',view.trustedNetworks)}
    <section aria-label="How these settings are managed"><h2>Management</h2><ul>{#each view.runtime as line (line)}<li>{line}</li>{/each}</ul></section>
    {/if}
    <section aria-label="Limits"><h2>Limits</h2><ul>{#each view.limits as line (line)}<li>{line}</li>{/each}</ul></section>
    {#if !editable}
      <section aria-label="Not available in this build"><h2>Not available in this build</h2><ul>{#each view.unavailable as line (line)}<li>{line}</li>{/each}</ul></section>
    {/if}
  {:else if !loading}
    <p role="status">Host settings have not been loaded.</p>
  {/if}
</section>
