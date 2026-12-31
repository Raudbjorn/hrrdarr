<script lang="ts">
  import { useTranslation } from './i18n';
  import { onDestroy, untrack } from 'svelte';
  import { listLibrary } from './api';
  import type { LibraryItem, MediaDomain } from './api.generated';

  const tr = useTranslation();

  const RESULTS = 8, TYPING_PAUSE_MS = 250;
  let { domains, chosen, onpick }: {
    domains: readonly MediaDomain[]; chosen: string; onpick: (item: LibraryItem | null) => void;
  } = $props();
  let term = $state(''), results = $state.raw<LibraryItem[]>([]), message = $state('');
  let timer: ReturnType<typeof setTimeout> | undefined, epoch = 0;
  onDestroy(() => { clearTimeout(timer); ++epoch; });

  function type() {
    clearTimeout(timer);
    const version = ++epoch, q = term.trim();
    results = []; message = '';
    if (!q) return;
    timer = setTimeout(async () => {
      const pages = await Promise.all(domains.map(domain => listLibrary(domain, 0, { q, limit: RESULTS })));
      if (version !== epoch) return;
      const failed = pages.find(page => !page.ok);
      if (failed && !failed.ok) { message = `Titles could not be searched. ${failed.error}`; return; }
      results = pages.flatMap(page => page.ok ? page.data.items : []);
      const more = pages.some(page => page.ok && page.data.total > page.data.items.length);
      message = !results.length ? 'No title in the library matches.' : more ? 'More titles match. Keep typing to narrow them.' : '';
    }, TYPING_PAUSE_MS);
  }
  // Titles of the library that was chosen before must not stay on offer.
  const library = $derived(domains.join());
  $effect(() => { void library; untrack(type); });
  function pick(item: LibraryItem | null) {
    clearTimeout(timer); ++epoch;
    term = ''; results = []; message = '';
    onpick(item);
  }
</script>

{#if chosen}
  <p>{tr("Title:")} <strong>{chosen}</strong> <button type="button" onclick={() => pick(null)}>{tr("Clear title")}</button></p>
{:else}
  <div class="picker">
    <label>{tr("Title")}<input type="search" maxlength="200" autocomplete="off" placeholder={tr("Search your library")} bind:value={term} oninput={type} /></label>
    {#if results.length}
      <ul aria-label={tr("Matching titles")}>
        {#each results as item (`${item.media_type}:${item.id}`)}
          <li><button type="button" onclick={() => pick(item)}>{item.title}{item.year === null ? '' : ` (${item.year})`}{domains.length > 1 ? (item.media_type === 'tv' ? ' · TV' : ' · Movie') : ''}</button></li>
        {/each}
      </ul>
    {/if}
    <p role="status">{message}</p>
  </div>
{/if}

<style>
  .picker { min-width: 0; }
  ul { list-style: none; margin: .3rem 0; padding: 0; display: grid; gap: .25rem; }
  li button { width: 100%; text-align: start; overflow-wrap: anywhere; }
  p:empty { display: none; }
</style>
