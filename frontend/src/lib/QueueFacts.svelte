<script lang="ts">
  import { useTranslation } from './i18n';
  import { queueFacts } from './api';
  import type { MediaDomain } from './api.generated';

  const tr = useTranslation();
  let { domain, title, columns = false }: { domain: MediaDomain; title: string; columns?: boolean } = $props();
  // Up to eight client scopes can share a page. Only parse releases near the viewport.
  let visible = $state(false);
  function observe(node: Element) {
    if (visible) return;
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) {
        visible = true;
        observer.disconnect();
      }
    }, { rootMargin: '300px' });
    observer.observe(node);
    return () => observer.disconnect();
  }
  const facts = $derived(visible ? queueFacts(domain, title) : null);
</script>

{#snippet values(quality:string, languages:string, formats:string)}
  {#if columns}
    <td {@attach observe}><small>{tr("Quality:")} </small>{quality}</td>
    <td><small>{tr("Languages:")} </small>{languages}</td>
    <td><small>{tr("Custom formats:")} </small>{formats}</td>
  {:else}
    <small {@attach observe}>{tr("Quality:")} {quality} {tr("· Languages:")} {languages} {tr("· Custom formats:")} {formats}</small>
  {/if}
{/snippet}

{#await facts}
  {@render values('…','…','…')}
{:then result}
  {#if result?.ok}
    {@const data = result.data}
    {@render values(data.parsed?.quality_name ?? 'Unknown',data.parsed?.languages.join(', ') || 'Unknown',
      `${data.custom_formats.map(f => f.name).join(', ') || 'None'} (${data.custom_format_score})`)}
  {:else}
    {@render values(result ? 'Unavailable' : '…','—','—')}
  {/if}
{/await}

<style>
  small { font-weight:400; color:var(--muted, #485f72) }
  td { padding:.65rem .4rem; border-bottom:1px solid #dce3e9; vertical-align:top }
  td small { display:none }
  @media(max-width:960px){
    td { padding:.55rem .2rem; border:0 }
    td small { display:block }
  }
</style>
