<script lang="ts">
  import { onMount } from 'svelte';
  import { listQualityProfiles } from './api';
  import type { MediaDomain, QualityProfilePage } from './api.generated';
  import { chooseProfile } from './setup-draft';

  /** `null` is an explicit "no profile"; `undefined` means nothing was chosen or preselected yet. */
  let { domain, preferred, value = $bindable() }: { domain: MediaDomain; preferred?: number; value: number | null | undefined } = $props();
  let page = $state<QualityProfilePage | null>(null), error = $state('');
  let alive = true;
  async function load() {
    error = '';
    const result = await listQualityProfiles(domain);
    if (!alive) return;
    if (!result.ok) { error = result.error; return; }
    const found = result.data;
    if (value === undefined) value = preferred !== undefined && found.total > found.items.length ? preferred : chooseProfile(found.items, preferred);
    page = found;
  }
  onMount(() => { void load(); return () => { alive = false; }; });
</script>

<!-- A bound select turns an undefined value into its first option, so it waits for the choice. -->
{#if page}<label>Quality profile for imported titles<select bind:value>
  <option value={null}>Unassigned</option>
  {#if value && !page.items.some(p => p.id === value)}<option {value}>Profile {value}</option>{/if}
  {#each page.items as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
</select></label>
{:else if !error}<p role="status">Reading quality profiles…</p>{/if}
{#if error}<p role="alert">{error}</p><button type="button" onclick={load}>Retry profiles</button>{/if}
{#if value === null}<p role="note">Titles without a quality profile are monitored, but every release for them is rejected.</p>{/if}
