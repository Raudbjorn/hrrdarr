<script lang="ts">
  // One artwork image with a text fallback, filling its parent's box. A missing path, a 404 (no
  // artwork yet) or any failed load shows the fallback instead of a broken image. An installed
  // session loads the image with its tab proof, which a plain <img src> cannot send. A failure
  // is remembered per `attempt`: bumping it retries the same path.
  import { fileBlob, installedFiles } from './api';
  import { artworkAttemptKey } from './artwork';

  let { path, alt, fallback, attempt = 0 }: { path: string | null; alt: string; fallback: string; attempt?: number } = $props();
  let failedKey = $state<string | null>(null);
  const key = $derived(artworkAttemptKey(path, attempt));
  const failed = $derived(key === null || failedKey === key);

  function load(node: HTMLImageElement, source: string | null) {
    if (source === null) return;
    const attemptKey = key;
    if (!installedFiles()) { node.src = source; return; }
    const abort = new AbortController();
    let url: string | undefined;
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return;
      observer.disconnect();
      void fileBlob(source, abort.signal).then(file => {
        if (abort.signal.aborted) return;
        if (!file?.type.startsWith('image/')) { failedKey = attemptKey; return; }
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
  {#key key}
    <img use:load={path} {alt} loading="lazy" onerror={() => failedKey = key} />
  {/key}
{/if}

<style>
  img, .artwork-fallback { display: block; width: 100%; height: 100%; border-radius: inherit; }
  img:not([src]) { visibility: hidden; }
  img { object-fit: cover; }
  .artwork-fallback { display: grid; place-items: center; text-align: center; background: #edf1f4; color: #526574; font-size: .8rem; }
</style>
