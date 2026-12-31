<script lang="ts">
  import { useTranslation } from './i18n';
  import { onMount } from 'svelte';
  import { createRescanCommand, getRescanCommand } from './api';
  import { rescanSettled, rescanText } from './rescan-state';
  import UnmatchedFiles from './UnmatchedFiles.svelte';
  import type { MediaDomain, RescanCommand } from './api.generated';

  const tr = useTranslation();

  // Scan once on arrival, for a title that was just added with its folder.
  let { domain, id, consumeStart, disabled, oncomplete }: {
    domain: MediaDomain; id: number; consumeStart: () => boolean; disabled: boolean; oncomplete: (command: RescanCommand) => void;
  } = $props();
  const POLL_MS = 2000;
  let command = $state<RescanCommand | null>(null), requesting = $state(false), error = $state('');
  let alive = true, timer: ReturnType<typeof setTimeout> | undefined;
  const running = $derived(requesting || (command !== null && !rescanSettled(command)));

  function follow(next: RescanCommand) {
    command = next;
    clearTimeout(timer);
    if (!rescanSettled(next)) timer = setTimeout(() => void poll(), POLL_MS);
    else oncomplete(next);
  }
  async function poll() {
    if (!alive || !command) return;
    if (document.hidden) { timer = setTimeout(() => void poll(), POLL_MS); return; }
    const result = await getRescanCommand(domain, command.id);
    if (!alive) return;
    if (result.ok) { error = ''; follow(result.data); return; }
    // The scan carries on without this page, so keep asking unless its record is gone.
    error = `The scan's progress could not be read. ${result.error}`;
    if (result.status === 404) command = null;
    else timer = setTimeout(() => void poll(), POLL_MS);
  }
  async function scan() {
    if (running) return;
    requesting = true; error = ''; command = null;
    const result = await createRescanCommand(domain, id);
    if (!alive) return;
    requesting = false;
    const queued = result.ok ? result.data.commands[0] : undefined;
    if (queued) { follow(queued); return; }
    error = !result.ok && result.code !== 'rescan_target_busy' ? `The scan could not be started. ${result.error}`
      : 'Files of this title are being imported or moved. Scan again when that has finished.';
  }
  onMount(() => {
    if (consumeStart()) void scan();
    return () => { alive = false; clearTimeout(timer); };
  });
</script>

<div class="folder-scan">
  <button disabled={disabled || running} onclick={scan}>{tr("Scan folder for files")}</button>
  {#if requesting}<span role="status">{tr("Requesting a scan…")}</span>
  {:else if command}<span role="status">{rescanText(command)}</span><UnmatchedFiles {command} />{/if}
  {#if error}<p role="alert" class="error">{tr(error)}</p>{/if}
</div>

<style>
  .folder-scan { display: inline-flex; flex-wrap: wrap; align-items: center; gap: .5rem; }
</style>
