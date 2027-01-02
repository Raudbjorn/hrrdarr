<script lang="ts">
  import { commandMessages, type CommandMessageSnapshot } from './command-messages';
  import { realtimeHub, refreshOn } from './realtime';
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
  let stale = $state(false);
  let messages = $state.raw<CommandMessageSnapshot>(commandMessages.snapshot());
  onMount(() => {
    let warning: ReturnType<typeof setTimeout> | undefined;
    const connection = realtimeHub.subscribeStatus(({overall}) => {
      if (overall === 'idle' || overall === 'live') {
        clearTimeout(warning);
        warning = undefined;
        stale = false;
      } else {
        warning ??= setTimeout(() => { stale = true; }, 180_000);
      }
    });
    const unwatch = commandMessages.subscribe(value => { messages = value; });
    const unsubscribe = realtimeHub.subscribe(['command', 'resync'], event => {
      if (event.topic === 'resync') commandMessages.clear(event.domain);
      else commandMessages.ingest(event.domain, event.resource);
    });
    return () => { clearTimeout(warning); connection(); unsubscribe(); unwatch(); commandMessages.clear(); };
  });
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
    const unsubscribe = refreshOn(['queue', 'queue/status', 'queue/details', 'health'], refresh);
    document.addEventListener('visibilitychange',refresh);
    return ()=>{unsubscribe(); alive=false;clearTimeout(timer);document.removeEventListener('visibilitychange',refresh);};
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
  <div class="messages" aria-live="polite" aria-relevant="additions text">
    {#if stale}
      <div class="toast">{translate('Live updates disconnected. Polling and reconnection attempts continue.')}
        <button onclick={() => window.location.reload()}>{translate('Reload page')}</button>
      </div>
    {/if}
    {#each messages.items as item (item.key)}
      <div class="toast" class:failed={item.tone === 'failed'}>
        <button aria-label={translate('Dismiss') + ' ' + item.title} onclick={() => commandMessages.dismiss(item.key)}>×</button>
        <strong>{item.domain === 'tv' ? 'TV' : translate('Movies')} · {item.title}</strong>
        {translate(item.statusLabel)} {item.detail}
      </div>
    {/each}
  </div>
</nav>

<style>
  .messages { position:fixed; z-index:20; bottom:1rem; left:.5rem; width:min(14rem,95vw); max-height:40vh; overflow:auto }
  .toast { background:var(--panel,white); color:var(--ink,#192632); border:1px solid var(--line,#52606d); border-inline-start:5px solid var(--link,#245ba8); border-radius:.3rem; padding:.6rem; margin-top:.4rem; overflow-wrap:anywhere }
  .toast.failed { border-inline-start-color:var(--danger,#9b281d) }
  .toast strong { padding:0 }
  .toast button { float:right; margin-left:.3rem }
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
