<script lang="ts">
  import { onMount } from 'svelte';
  import { useTranslation } from './i18n';
  import { unresolvedWrites, type UnresolvedWriteRecord } from './unresolved-writes';

  const tr = useTranslation();
  let { onnavigate }: { onnavigate: (hash: string) => Promise<boolean> } = $props();
  let items = $state<readonly UnresolvedWriteRecord[]>([]);
  let busyKey = $state<string | null>(null);

  onMount(() => unresolvedWrites.subscribe((next) => { items = next; }));

  async function reconcile(item: UnresolvedWriteRecord) {
    if (busyKey === item.key) return;
    if (item.routeHash && location.hash !== item.routeHash) {
      if(await onnavigate(item.routeHash)===false)return;
    }
    if (!item.onReconcile) return;
    busyKey = item.key;
    try {
      await item.onReconcile();
    } finally {
      if (busyKey === item.key) busyKey = null;
    }
  }
</script>

{#if items.length > 0}
  <aside
    class="unresolved-write-banner"
    aria-label={tr("Unresolved write status")}
    aria-live="polite"
    data-testid="unresolved-write-banner"
  >
    <div class="banner-header">
      <strong>{tr("Unresolved write outcomes")} ({items.length})</strong>
      <span>{tr("Not retried automatically. Reconcile saved state before issuing another write.")}</span>
    </div>
    <ul>
      {#each items as item (item.key)}
        <li data-unresolved-key={item.key} data-request-id={item.requestId}>
          <div class="entry-details">
            <span class="entry-summary">{tr(item.summary)}</span>
            <span class="entry-uuid">{item.key.startsWith('import:') && item.key.endsWith(item.requestId)?tr('Operation ID:'):item.key.startsWith('search:')?tr('Search ID:'):tr('Local reference:')} <code>{item.requestId}</code></span>
          </div>
          <div class="entry-actions">
            {#if item.onReconcile || item.routeHash}
              <button
                type="button"
                disabled={busyKey === item.key}
                onclick={() => void reconcile(item)}
              >{tr("Reconcile")}</button>
            {/if}
            <button
              type="button"
              onclick={() => unresolvedWrites.dismiss(item.key)}
            >{tr("Dismiss")}</button>
          </div>
        </li>
      {/each}
    </ul>
  </aside>
{/if}

<style>
  .unresolved-write-banner {
    background: #fff8e6;
    color: #4a3000;
    border: 1px solid #d49b27;
    border-left: 4px solid #b86b00;
    border-radius: 4px;
    padding: .85rem 1rem;
    margin: 0 0 1rem;
  }
  .banner-header {
    display: flex;
    flex-wrap: wrap;
    gap: .4rem .8rem;
    align-items: baseline;
    margin-bottom: .5rem;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    gap: .5rem;
  }
  li {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    align-items: center;
    gap: .5rem 1rem;
    padding-top: .5rem;
    border-top: 1px solid #e6c675;
  }
  .entry-details {
    display: grid;
    gap: .15rem;
    min-width: 0;
  }
  .entry-summary {
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .entry-uuid {
    font-size: .88rem;
    overflow-wrap: anywhere;
  }
  .entry-uuid code {
    background: #f5e6bf;
    color: #3d2600;
    padding: .1rem .35rem;
    border-radius: 3px;
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    font-size: .85em;
  }
  .entry-actions {
    display: flex;
    flex-wrap: wrap;
    gap: .4rem;
  }
</style>
