<script lang="ts">
  import { onMount } from 'svelte';
  import { listQualityProfiles } from './api';
  import type { MediaDomain, QualityProfileSummary } from './api.generated';
  import { chooseProfile } from './setup-draft';

  /** `null` is an explicit "no profile"; `undefined` means nothing was chosen or preselected yet. */
  let { domain, preferred, value = $bindable() }: { domain: MediaDomain; preferred?: number; value: number | null | undefined } = $props();
  let profiles = $state<QualityProfileSummary[] | null>(null), error = $state('');
  let alive = true;
  async function load() {
    error = '';
    const found: QualityProfileSummary[] = [];
    // The list is paged; an empty page ends it even if profiles are removed meanwhile.
    for (;;) {
      const result = await listQualityProfiles(domain, found.length);
      if (!alive) return;
      if (!result.ok) { error = result.error; return; }
      found.push(...result.data.items);
      if (!result.data.items.length || found.length >= result.data.total) break;
    }
    if (value === undefined) value = chooseProfile(found, preferred);
    profiles = found;
  }
  onMount(() => { void load(); return () => { alive = false; }; });
</script>

<!-- A bound select turns an undefined value into its first option, so it waits for the choice. -->
{#if profiles}<label>Quality profile for imported titles<select bind:value>
  <option value={null}>Unassigned</option>
  {#if value && !profiles.some(p => p.id === value)}<option {value}>Profile {value}</option>{/if}
  {#each profiles as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
</select></label>
{:else if !error}<p role="status">Reading quality profiles…</p>{/if}
{#if error}<p role="alert">{error}</p><button type="button" onclick={load}>Retry profiles</button>{/if}
{#if value === null}<p role="note">Titles without a quality profile are monitored, but every release for them is rejected.</p>{/if}
