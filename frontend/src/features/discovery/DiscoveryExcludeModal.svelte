<script lang="ts">
  import { tick } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { DiscoveryMovie } from '../../lib/api.generated';
  import ArtworkImage from '../../lib/ArtworkImage.svelte';
  import { thumbnailPath } from '../../lib/artwork';
  import { posterPath } from '../../lib/discovery-view';

  const tr = useTranslation();

  let {
    artworkAttempt = 0,
    saving = false,
    onconfirm,
  }: {
    artworkAttempt?: number;
    saving?: boolean;
    onconfirm: (movie: DiscoveryMovie) => Promise<boolean>;
  } = $props();

  let dialog: HTMLDialogElement;
  let heading = $state<HTMLHeadingElement>();
  let opener: HTMLElement | null = null;
  let movie = $state<DiscoveryMovie | null>(null);

  export async function open(target: DiscoveryMovie, trigger?: HTMLElement | null) {
    opener = trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    movie = target;
    dialog.showModal();
    await tick();
    heading?.focus();
  }

  function close() {
    if (dialog.open) dialog.close();
  }

  async function confirm() {
    if (!movie || saving) return;
    const ok = await onconfirm(movie);
    if (ok) close();
  }
</script>

<dialog
  bind:this={dialog}
  aria-labelledby="exclude-movie-heading"
  oncancel={event => { if (saving) event.preventDefault(); }}
  onclose={() => { opener?.focus(); opener = null; }}
>
  {#if movie}
    <h2 id="exclude-movie-heading" tabindex="-1" bind:this={heading}>
      {tr('Exclude movie')}
    </h2>
    <div class="summary">
      <span class="poster">
        <ArtworkImage path={thumbnailPath(posterPath(movie.tmdb_id))} attempt={artworkAttempt} alt="" fallback="No poster" />
      </span>
      <div>
        <p class="title"><strong>{movie.title}</strong>{movie.year ? ` (${movie.year})` : ''}</p>
        <p class="meta">TMDB {movie.tmdb_id}</p>
        <p>{tr('Excluding this movie hides it from Discover and prevents movie import lists from adding it automatically.')}</p>
      </div>
    </div>
    <div class="dialog-actions">
      <button type="button" disabled={saving} onclick={close}>{tr('Cancel')}</button>
      <button type="button" class="primary" disabled={saving} onclick={confirm}>
        {saving ? tr('Excluding…') : tr('Exclude movie')}
      </button>
    </div>
  {/if}
</dialog>

<style>
  dialog {
    width: min(30rem, 92vw);
    padding: 1.25rem;
    border: 1px solid #cbd5de;
    border-radius: 0.5rem;
    background: #fff;
    color: #243746;
  }
  dialog::backdrop { background: rgba(16, 35, 53, 0.55); }
  h2 { margin: 0 0 0.75rem; }
  .summary { display: flex; gap: 0.85rem; align-items: flex-start; }
  .poster { display: block; width: 3.5rem; height: 5.25rem; flex: none; border-radius: 4px; overflow: hidden; background: #e4ebf1; }
  .title { margin: 0 0 0.25rem; }
  .meta { margin: 0 0 0.5rem; font-size: 0.85rem; color: var(--muted, #485f72); }
  .dialog-actions { display: flex; justify-content: flex-end; gap: 0.6rem; margin-top: 1rem; }
  :global(html[data-theme='dark']) dialog {
    background: #192632;
    color: #e6eef5;
    border-color: #495d6f;
  }
</style>
