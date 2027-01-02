<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import { copyTextToClipboard, type ExternalLink } from '../../lib/detail-links';

  const tr = useTranslation();

  let { links, inverted = false }: { links: readonly ExternalLink[]; inverted?: boolean } = $props();
  let copiedId = $state<string | null>(null);
  let copyMessage = $state('');
  let timer: ReturnType<typeof setTimeout> | undefined;

  async function copy(link: ExternalLink) {
    if (!link.copyValue) return;
    clearTimeout(timer);
    const label = link.copyLabel ?? link.label;
    const ok = await copyTextToClipboard(link.copyValue);
    if (ok) {
      copiedId = link.id;
      copyMessage = `Copied ${label} ${link.copyValue}.`;
    } else {
      copiedId = null;
      copyMessage = `Could not copy ${label} ${link.copyValue}.`;
    }
    timer = setTimeout(() => {
      copiedId = null;
    }, 2500);
  }
</script>

{#if links.length}
  <nav class="external-links" class:inverted aria-label={tr('External links')}>
    <ul class="link-list">
      {#each links as link (link.id)}
        <li class="link-item">
          <a href={link.href} target="_blank" rel="noopener noreferrer">{link.label}</a>
          {#if link.copyValue}
            <button
              type="button"
              class="copy-btn"
              onclick={() => void copy(link)}
            >
              {copiedId === link.id ? tr('Copied') : tr('Copy')}
              <span class="id-value">{link.copyValue}</span>
              <span class="sr-only"> ({link.copyLabel ?? link.label})</span>
            </button>
          {/if}
        </li>
      {/each}
    </ul>
    <span class="sr-only" role="status" aria-live="polite">{copyMessage}</span>
  </nav>
{/if}

<style>
  .external-links { margin-top: .5rem; }
  .link-list { display: flex; flex-wrap: wrap; gap: .4rem .6rem; list-style: none; padding: 0; margin: 0; align-items: center; }
  .link-item { display: inline-flex; align-items: center; gap: .25rem; flex-wrap: nowrap; }
  .link-item a {
    display: inline-flex;
    align-items: center;
    padding: .25rem .55rem;
    border-radius: 4px;
    border: 1px solid #8ea3b5;
    background: #eef4fa;
    color: #16447c;
    font-size: .85rem;
    font-weight: 600;
    text-decoration: none;
  }
  .link-item a:hover { background: #dde9f7; text-decoration: underline; }
  .copy-btn {
    display: inline-flex;
    align-items: center;
    gap: .25rem;
    padding: .22rem .45rem;
    font-size: .78rem;
    min-height: 1.85rem;
    border: 1px solid #8ea3b5;
    background: #ffffff;
    color: #243746;
  }
  .id-value { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: .76rem; }
  .inverted .link-item a {
    background: #20374c;
    border-color: #6b88a3;
    color: #bfe0ff;
  }
  .inverted .link-item a:hover { background: #2c4a66; color: #ffffff; }
  .inverted .copy-btn {
    background: #1a2d3f;
    border-color: #6b88a3;
    color: #edf4fb;
  }
  .inverted .copy-btn:hover { background: #274159; color: #ffffff; }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
</style>
