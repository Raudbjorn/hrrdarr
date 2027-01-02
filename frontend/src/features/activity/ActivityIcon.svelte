<script lang="ts">
  export type ActivityIconName =
    | 'downloading'
    | 'queued'
    | 'paused'
    | 'completed'
    | 'stalled'
    | 'warning'
    | 'failed'
    | 'importing'
    | 'unknown'
    | 'torrent'
    | 'usenet'
    | 'grab'
    | 'import'
    | 'failure'
    | 'blocked'
    | 'deletion'
    | 'rename'
    | 'ignored'
    | 'snapshot'
    | 'info'
    | 'trash'
    | 'filter'
    | 'sliders'
    | 'manual-import'
    | 'refresh';

  let { name, size = 16 }: { name: ActivityIconName; size?: number } = $props();
</script>

<svg
  class="activity-icon"
  width={size}
  height={size}
  viewBox="0 0 16 16"
  fill="none"
  stroke="currentColor"
  stroke-width="1.6"
  stroke-linecap="round"
  stroke-linejoin="round"
  aria-hidden="true"
  focusable="false"
>
  {#if name === 'downloading' || name === 'grab'}
    <path d="M8 2.5v7.5" />
    <path d="M4.75 7.25 8 10.5l3.25-3.25" />
    <path d="M2.5 13h11" />
  {:else if name === 'queued'}
    <circle cx="8" cy="8" r="5.5" />
    <path d="M8 5v3.2l2.2 1.3" />
  {:else if name === 'paused'}
    <rect x="4" y="3" width="2.5" height="10" rx="0.6" />
    <rect x="9.5" y="3" width="2.5" height="10" rx="0.6" />
  {:else if name === 'completed'}
    <circle cx="8" cy="8" r="5.5" />
    <path d="M5.4 8.2 7.2 10l3.5-3.8" />
  {:else if name === 'stalled' || name === 'warning' || name === 'blocked'}
    <path d="M8 2.4 13.8 13H2.2L8 2.4Z" />
    <path d="M8 6.3v3.2" />
    <circle cx="8" cy="11.3" r="0.6" fill="currentColor" stroke="none" />
  {:else if name === 'failed' || name === 'failure'}
    <circle cx="8" cy="8" r="5.5" />
    <path d="m5.8 5.8 4.4 4.4M10.2 5.8l-4.4 4.4" />
  {:else if name === 'importing' || name === 'import' || name === 'manual-import'}
    <path d="M3 10.5v2a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1v-2" />
    <path d="M8 2.5v7" />
    <path d="M5.2 6.8 8 9.6l2.8-2.8" />
  {:else if name === 'torrent'}
    <circle cx="4" cy="4.2" r="1.7" />
    <circle cx="12" cy="4.2" r="1.7" />
    <circle cx="8" cy="12" r="1.7" />
    <path d="M5.4 5.2 7.2 10.4M10.6 5.2 8.8 10.4M5.7 4.2h4.6" />
  {:else if name === 'usenet'}
    <rect x="2.5" y="2.8" width="11" height="3.2" rx="0.8" />
    <rect x="2.5" y="6.8" width="11" height="3.2" rx="0.8" />
    <rect x="2.5" y="10.8" width="11" height="2.6" rx="0.8" />
  {:else if name === 'deletion' || name === 'trash'}
    <path d="M3 4.5h10" />
    <path d="M6 4.5V3h4v1.5" />
    <path d="M4.5 4.5 5.2 13h5.6l.7-8.5" />
    <path d="M6.8 7v3.8M9.2 7v3.8" />
  {:else if name === 'rename'}
    <path d="M3 11.5 10.8 3.7l1.8 1.8L4.8 13.3 2.5 13.8l.5-2.3Z" />
    <path d="M9.6 4.9 11.4 6.7" />
  {:else if name === 'ignored'}
    <circle cx="8" cy="8" r="5.5" />
    <path d="m4.2 4.2 7.6 7.6" />
  {:else if name === 'snapshot'}
    <rect x="2.5" y="3.5" width="11" height="9.5" rx="1" />
    <path d="M2.5 6.5h11M6.2 9.2h3.6" />
  {:else if name === 'info'}
    <circle cx="8" cy="8" r="5.5" />
    <path d="M8 7.2v3.6" />
    <circle cx="8" cy="5.1" r="0.65" fill="currentColor" stroke="none" />
  {:else if name === 'filter'}
    <path d="M2.5 3.5h11l-4.2 5v4l-2.6 1.2V8.5l-4.2-5Z" />
  {:else if name === 'sliders'}
    <path d="M2.5 4.5h11M2.5 8h11M2.5 11.5h11" />
    <circle cx="5.5" cy="4.5" r="1.3" fill="var(--panel, #fff)" />
    <circle cx="10.5" cy="8" r="1.3" fill="var(--panel, #fff)" />
    <circle cx="6.5" cy="11.5" r="1.3" fill="var(--panel, #fff)" />
  {:else if name === 'refresh'}
    <path d="M13 8a5 5 0 1 1-1.3-3.4" />
    <path d="M13 2.8v2.6h-2.6" />
  {:else}
    <circle cx="8" cy="8" r="5.5" />
    <path d="M6.5 6.3a1.6 1.6 0 1 1 2.4 1.4c-.6.4-.9.7-.9 1.5" />
    <circle cx="8" cy="11.3" r="0.6" fill="currentColor" stroke="none" />
  {/if}
</svg>

<style>
  .activity-icon {
    display: inline-block;
    flex-shrink: 0;
    vertical-align: -0.18em;
  }
</style>
