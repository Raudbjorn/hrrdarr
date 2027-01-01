<script lang="ts">
  import { onMount } from 'svelte';
  import { useTranslation } from './i18n';
  import { getWorkspaceCounts } from './api';
  import type { MediaDomain, WorkspaceCounts } from './api.generated';
  import { activeNavHref, hashFor, libraryHash, SETTINGS_INDEX_HASH, SETTINGS_SECTIONS, type Route } from './routes';

  let { route, domain, importHref }: { route: Route; domain: MediaDomain; importHref: string } = $props();
  // A keyboard user can activate a link before the queued toggle event.
  // Keep the native disclosure as the only source of its open state.
  const translate = useTranslation();
  let disclosure: HTMLDetailsElement;
  let compact = $state(false);
  let counts = $state<WorkspaceCounts|null>(null);
  const COUNT_INTERVAL_MS = 60_000;
  onMount(() => {
    let alive=true, reading=false, timer:ReturnType<typeof setTimeout>;
    async function refresh() {
      clearTimeout(timer);
      if(document.hidden||reading)return;
      reading=true;
      const result=await getWorkspaceCounts();
      if(!alive)return;
      reading=false;
      counts=result.ok?result.data:null;
      if(!document.hidden)timer=setTimeout(refresh,COUNT_INTERVAL_MS);
    }
    void refresh();
    document.addEventListener('visibilitychange',refresh);
    return ()=>{alive=false;clearTimeout(timer);document.removeEventListener('visibilitychange',refresh);};
  });
  onMount(() => {
    const breakpoint = matchMedia('(max-width: 800px)');
    const resize = () => { compact = breakpoint.matches; disclosure.open = !compact; };
    resize();
    breakpoint.addEventListener('change', resize);
    return () => breakpoint.removeEventListener('change', resize);
  });
  const current = $derived(activeNavHref(route, importHref));
</script>

{#snippet link(label: string, href: string, count?:number)}
  {@const badge=count && Number.isSafeInteger(count) && count>0?`workspace-${label}`:undefined}
  <a {href} aria-label={translate(label)} aria-describedby={badge} aria-current={href === current ? 'page' : undefined} onclick={() => { if (compact) disclosure.open = false; }}>{translate(label)}
    {#if badge}<span class="badge" id={badge}>{count}</span>{/if}
  </a>
{/snippet}

<nav aria-label={translate('Workspace')}>
  <details bind:this={disclosure} open>
    <summary>{translate('Workspace')}</summary>
    <div class="links">
      <div class="section">
        {@render link('Library', hashFor('library'))}
        {@render link('TV', libraryHash('tv'))}
        {@render link('Movies', libraryHash('movies'))}
        {@render link('Add', `#/add/${domain}`)}
        {@render link('Import existing', importHref)}
        {@render link('Discover movies', hashFor('discover'))}
        {@render link('Collections', hashFor('collections'))}
        {@render link('Statistics', hashFor('statistics'))}
      </div>
      <div class="section">
        {@render link('Calendar', hashFor('calendar'))}
      </div>
      <div class="section">
        <strong>{translate('Wanted')}</strong>
        {@render link('Missing', hashFor('wanted-missing'))}
        {@render link('Cutoff', hashFor('wanted-cutoff'))}
      </div>
      <div class="section">
        <strong>{translate('Activity')}</strong>
        {@render link('Queue', hashFor('activity'),counts?.downloads)}
        {@render link('History', hashFor('history'))}
        {@render link('Blocklist', hashFor('blocklist'))}
      </div>
      <div class="section">
        {@render link('Settings', SETTINGS_INDEX_HASH)}
        {#each SETTINGS_SECTIONS as section (section.view)}
          {@render link(section.label, hashFor(section.view))}
        {/each}
      </div>
      <div class="section">
        <strong>{translate('System')}</strong>
        {@render link('Status', hashFor('status'))}
        {@render link('Health', hashFor('health'),counts?.health_issues)}
        {@render link('Tasks', hashFor('tasks'))}
        {@render link('Events', hashFor('events'))}
        {@render link('Application logs', hashFor('logs'))}
        {@render link('Update logs', hashFor('update-logs'))}
        {@render link('Updates', hashFor('updates'))}
        {@render link('Backup', hashFor('backup'))}
        {@render link('RSS', hashFor('rss'))}
      </div>
    </div>
  </details>
</nav>

<style>
  nav { background:#fff; border-right:1px solid #d7e0e7; min-width:0; }
  details { position:sticky; top:0; max-height:100dvh; overflow:auto; padding:1rem .75rem; }
  summary { display:none; font-weight:650; padding:.65rem; cursor:pointer; }
  .section + .section { border-top:1px solid #e2e9ee; padding-top:.55rem; margin-top:.55rem; }
  strong, a { display:block; padding:.38rem .8rem; line-height:1.35; }
  strong, a:first-child { color:var(--ink, #233747); font-weight:700; }
  a { color:var(--muted, #425768); text-decoration:none; border-radius:4px; }
  a:not(:first-child) { padding-inline-start:1.35rem; }
  .badge { float:right;padding:0 .45rem;border-radius:1rem;background:#194a8e;color:white;font-size:.85em;font-variant-numeric:tabular-nums }
  a:hover { background:#eff4f9; color:#183e76; text-decoration:underline; }
  a[aria-current] { background:#dfebfa; box-shadow:inset 3px 0 #245ba8; color:#143f79; font-weight:650; }
  @media(max-width:800px) {
    nav { border:0; border-bottom:1px solid #cbd5de; }
    details { padding:.2rem .6rem; max-height:none; position:static; }
    summary { display:list-item; }
    .links { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:.6rem; padding-bottom:1rem; }
    .section + .section { border-top:0; margin:0; padding:0; }
    strong, a, a:not(:first-child) { padding:.65rem .45rem; overflow-wrap:anywhere; }
  }
</style>
