<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import type { ReleaseChanges } from '../../lib/api.generated';

  const tr = useTranslation();

  let {
    version,
    changes = undefined,
    compact = false,
  }: {
    version: string;
    changes?: ReleaseChanges;
    compact?: boolean;
  } = $props();

  const hasNew = $derived((changes?.new?.length ?? 0) > 0);
  const hasFixed = $derived((changes?.fixed?.length ?? 0) > 0);
  const hasAny = $derived(hasNew || hasFixed);
</script>

{#if hasAny}
  <section class="changelog" class:compact aria-label={tr('Release changes for {0}', { 0: version })}>
    {#if !compact}
      <h3>{tr('Release changes for')} {version}</h3>
    {/if}
    {#if hasNew}
      <div class="change-group">
        <h4 class="badge-heading">
          <span class="badge badge-new">{tr('New')}</span>
        </h4>
        <ul>
          {#each changes?.new ?? [] as item, idx (`new:${idx}`)}
            <li>{item}</li>
          {/each}
        </ul>
      </div>
    {/if}
    {#if hasFixed}
      <div class="change-group">
        <h4 class="badge-heading">
          <span class="badge badge-fixed">{tr('Fixed')}</span>
        </h4>
        <ul>
          {#each changes?.fixed ?? [] as item, idx (`fixed:${idx}`)}
            <li>{item}</li>
          {/each}
        </ul>
      </div>
    {/if}
  </section>
{:else if !compact}
  <p class="no-notes">{tr('No release notes were included in the manifest for')} {version}.</p>
{/if}

<style>
  .changelog {
    border: 1px solid var(--line, #cbd5de);
    border-radius: 5px;
    padding: 0.85rem 1rem;
    margin: 0.75rem 0;
    max-width: 52rem;
  }
  .changelog.compact {
    padding: 0.55rem 0.75rem;
    margin: 0.45rem 0;
  }
  .changelog h3 {
    margin: 0 0 0.5rem;
  }
  .change-group + .change-group {
    margin-top: 0.65rem;
  }
  .badge-heading {
    margin: 0 0 0.35rem;
    font-size: 0.9rem;
  }
  .badge {
    display: inline-block;
    padding: 0.1rem 0.55rem;
    border-radius: 999px;
    font-size: 0.8rem;
    font-weight: 700;
  }
  .badge-new {
    background: #174c8f;
    color: #ffffff;
  }
  .badge-fixed {
    background: #166534;
    color: #ffffff;
  }
  ul {
    margin: 0;
    padding-left: 1.25rem;
  }
  li {
    margin: 0.25rem 0;
  }
  .no-notes {
    color: var(--muted, #485f72);
    font-size: 0.9rem;
  }
</style>
