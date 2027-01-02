<script lang="ts">
  import { useTranslation } from './i18n';
  import { onDestroy, untrack } from 'svelte';
  import { poster } from './poster';
  import { listLibrary } from './api';
  import type { LibraryItem, MediaDomain } from './api.generated';

  const tr = useTranslation();

  const RESULTS = 8, TYPING_PAUSE_MS = 250;
  let { domains, chosen, onpick, onadd }: {
    onadd?: (scope: MediaDomain, term: string) => void;
    domains: readonly MediaDomain[]; chosen: string; onpick: (item: LibraryItem | null) => void;
  } = $props();
  let term = $state(''), results = $state.raw<LibraryItem[]>([]), message = $state('');
  let timer: ReturnType<typeof setTimeout> | undefined, epoch = 0;
  onDestroy(() => { clearTimeout(timer); ++epoch; });

  function type() {
    clearTimeout(timer);
    const version = ++epoch, q = term.trim();
    results = []; message = ''; active = 0; ready = false;
    if (!q) return;
    timer = setTimeout(async () => {
      const pages = await Promise.all(domains.map(domain => listLibrary(domain, 0, { q, limit: RESULTS })));
      if (version !== epoch) return;
      const failed = pages.find(page => !page.ok);
      if (failed && !failed.ok) { message = `Titles could not be searched. ${failed.error}`; return; }
      results = pages.flatMap(page => page.ok ? page.data.items : []);
      ready = true;
      const more = pages.some(page => page.ok && page.data.total > page.data.items.length);
      message = !results.length ? 'No title in the library matches.' : more ? 'More titles match. Keep typing to narrow them.' : '';
    }, TYPING_PAUSE_MS);
  }
  // Titles of the library that was chosen before must not stay on offer.
  const library = $derived(domains.join());
  $effect(() => { void library; untrack(type); });
  function pick(item: LibraryItem | null) {
    clearTimeout(timer); ++epoch;
    term = ''; results = []; message = ''; active = 0; ready = false;
    onpick(item);
  }
  let input = $state<HTMLInputElement>();
  let active = $state(0), ready = $state(false);
  const options = $derived([...results.map(item => ({
    label: item.title + (item.year ? ' (' + item.year + ')' : '') + (item.media_type === 'tv' ? ' · TV' : ' · Movie'),
    poster: item.poster, choose: () => pick(item),
  })), ...domains.map(domain => ({
    label: tr('Add New') + (domain === 'tv' ? ' · TV' : ' · Movie') + ' — ' + term.trim(),
    poster: null, choose: () => { onadd?.(domain, term.trim()); close(); },
  }))]);
  export function focus() { input?.focus(); input?.select(); }
  function close() { term = ''; type(); }
  function navigate(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (event.key === 'Escape') { event.preventDefault(); close(); return; }
    if (!ready) return;
    if (event.key === 'Enter') { event.preventDefault(); options[active]?.choose(); return; }
    if (!['ArrowUp', 'ArrowDown'].includes(event.key)) return;
    event.preventDefault();
    active = (active + (event.key === 'ArrowDown' ? 1 : -1) + options.length) % options.length;
    document.getElementById('quick-' + active)?.scrollIntoView({block:'nearest'});
  }
</script>

{#if chosen}
  <p>{tr("Title:")} <strong>{chosen}</strong> <button type="button" onclick={() => pick(null)}>{tr("Clear title")}</button></p>
{:else if onadd}
  <div class="quick">
    <input bind:this={input} aria-label={tr('Quick search')} aria-keyshortcuts="s"
      role="combobox" aria-expanded={ready} aria-controls="quick-results" aria-autocomplete="list"
      aria-activedescendant={ready ? 'quick-' + active : undefined}
      placeholder={tr('Search series and movies')} maxlength="200" autocomplete="off"
      bind:value={term} oninput={type} onkeydown={navigate} onblur={close}/>
    <div class="matches" hidden={!ready && !message}>
      <p role="status">{message}</p>
      <ul role="listbox" id="quick-results" aria-label={tr('Matching titles')}>
        {#if ready}
          {#each options as option, i (option)}
            <li id={'quick-' + i} role="option" aria-selected={active === i}
              onkeydown={navigate} onmousedown={event => event.preventDefault()} onclick={option.choose}>
              {#if option.poster?.startsWith('/api/v1/')}<img alt="" use:poster={option.poster} />{/if}
              {option.label}
            </li>
          {/each}
        {/if}
      </ul>
    </div>
  </div>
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
  .quick { position:relative; min-width:0; flex:1 1 15rem; max-width:32rem }
  .quick input { width:100%; color:var(--ink,#192632); background:var(--panel,white) }
  .matches { position:absolute; inset-inline:0; top:100%; z-index:30; background:var(--panel,white); color:var(--ink,#192632); border:1px solid var(--line,#52606d); box-shadow:0 6px 16px #101a2426; max-height:55vh; overflow:auto }
  .matches li, .matches p { display:flex; align-items:center; gap:.6rem; padding:.5rem; overflow-wrap:anywhere }
  .matches li { cursor:pointer }
  .matches li:is([aria-selected="true"],:hover) { color:white; background:#285782 }
  img { width:2.25rem; height:3.25rem; object-fit:cover }
  .picker { min-width: 0; }
  ul { list-style: none; margin: .3rem 0; padding: 0; display: grid; gap: .25rem; }
  li button { width: 100%; text-align: start; overflow-wrap: anywhere; }
  p:empty { display: none; }
</style>
