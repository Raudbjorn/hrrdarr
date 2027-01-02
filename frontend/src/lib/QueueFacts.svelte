<script lang="ts">
  import { useTranslation } from './i18n';
  import { queueFacts } from './api';
  import type { MediaDomain } from './api.generated';

  const tr = useTranslation();
  let {
    domain,
    title,
    columns = false,
    showQuality = true,
    showLanguages = true,
    showCustomFormats = true,
  }: {
    domain: MediaDomain;
    title: string;
    columns?: boolean;
    showQuality?: boolean;
    showLanguages?: boolean;
    showCustomFormats?: boolean;
  } = $props();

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
  const anyColumn = $derived(!columns || showQuality || showLanguages || showCustomFormats);
  const facts = $derived(visible && anyColumn ? queueFacts(domain, title) : null);
</script>

{#snippet values(quality: string, languages: string, formats: string)}
  {#if columns}
    {#if showQuality}
      <td {@attach observe}><small>{tr('Quality:')} </small>{quality}</td>
    {/if}
    {#if showLanguages}
      {#if !showQuality}
        <td {@attach observe}><small>{tr('Languages:')} </small>{languages}</td>
      {:else}
        <td><small>{tr('Languages:')} </small>{languages}</td>
      {/if}
    {/if}
    {#if showCustomFormats}
      {#if !showQuality && !showLanguages}
        <td {@attach observe}><small>{tr('Custom formats:')} </small>{formats}</td>
      {:else}
        <td><small>{tr('Custom formats:')} </small>{formats}</td>
      {/if}
    {/if}
  {:else}
    <small {@attach observe}>{tr('Quality:')} {quality} {tr('· Languages:')} {languages} {tr('· Custom formats:')} {formats}</small>
  {/if}
{/snippet}

{#if anyColumn}
  {#await facts}
    {@render values('…', '…', '…')}
  {:then result}
    {#if result?.ok}
      {@const data = result.data}
      {@render values(
        data.parsed?.quality_name ?? 'Unknown',
        data.parsed?.languages.join(', ') || 'Unknown',
        `${data.custom_formats.map(f => f.name).join(', ') || 'None'} (${data.custom_format_score})`,
      )}
    {:else}
      {@render values(result ? 'Unavailable' : '…', '—', '—')}
    {/if}
  {/await}
{/if}

<style>
  small { font-weight: 400; color: var(--muted, #485f72); }
  td { padding: .65rem .4rem; border-bottom: 1px solid #dce3e9; vertical-align: top; }
  td small { display: none; }
  @media (max-width: 960px) {
    td { padding: .55rem .2rem; border: 0; }
    td small { display: block; }
  }
</style>
