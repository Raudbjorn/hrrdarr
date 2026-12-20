<script lang="ts">
  // One artwork image with a text fallback, filling its parent's box. A missing path, a 404 (no
  // artwork yet) or any failed load shows the fallback instead of a broken image. An installed
  // session loads the image with its tab proof, which a plain <img src> cannot send.
  import { fileBlob, installedFiles } from './api';

  let { path, alt, fallback }: { path: string | null; alt: string; fallback: string } = $props();
  let failedPath = $state<string | null>(null);
  const failed = $derived(path === null || failedPath === path);

  function load(node: HTMLImageElement, source: string | null) {
    if (source === null) return;
    if (!installedFiles()) { node.src = source; return; }
    const abort = new AbortController();
    let url: string | undefined;
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return;
      observer.disconnect();
      void fileBlob(source, abort.signal).then(file => {
        if (abort.signal.aborted) return;
        if (!file?.type.startsWith('image/')) { failedPath = source; return; }
        url = URL.createObjectURL(file);
        node.src = url;
      });
    });
    observer.observe(node);
    return { destroy() {
      observer.disconnect();
      abort.abort();
      if (url) URL.revokeObjectURL(url);
    } };
  }
</script>

{#if failed}
  <span class="artwork-fallback">{fallback}</span>
{:else}
  {#key path}
    <img use:load={path} {alt} loading="lazy" onerror={() => failedPath = path} />
  {/key}
{/if}

<style>
  img, .artwork-fallback { display: block; width: 100%; height: 100%; border-radius: inherit; }
  img { object-fit: cover; }
  .artwork-fallback { display: grid; place-items: center; text-align: center; background: #edf1f4; color: #526574; font-size: .8rem; }
</style>
