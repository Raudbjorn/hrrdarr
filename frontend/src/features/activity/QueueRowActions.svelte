<script lang="ts">
  import type { Snippet } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { MediaDomain, QueueObservation, QueueSnapshot } from '../../lib/api.generated';
  import PathPicker from '../../lib/PathPicker.svelte';
  import ActivityIcon from './ActivityIcon.svelte';

  const tr = useTranslation();

  let {
    snapshot,
    item,
    domain,
    clientName,
    rowId,
    localPath,
    canImport,
    disabled,
    marking,
    clientControls,
    onpathchange,
    onimport,
    onmanualimport,
  }: {
    snapshot: QueueSnapshot;
    item: QueueObservation;
    domain: MediaDomain;
    clientName: string;
    rowId: string;
    localPath: string;
    canImport: boolean;
    disabled: boolean;
    marking: boolean;
    clientControls: Snippet<[QueueSnapshot, QueueObservation, string, boolean]>;
    onpathchange: (value: string) => void;
    onimport: () => void;
    onmanualimport: () => void;
  } = $props();

  const canLaunchManualImport = $derived(
    (item.download.completed && !item.failed) ||
    item.processing === 'blocked' ||
    !item.receipt_id,
  );
</script>

<div class="queue-row-actions">
  {#if canImport && item.processing !== 'blocked'}
    {#if !item.receipt_id}
      <div class="untracked-import">
        <label>
          {tr('Local file or folder for')} {item.download.name}
          <input
            disabled={marking}
            value={localPath}
            oninput={(e) => onpathchange(e.currentTarget.value)}
            placeholder="/downloads/…"
          />
        </label>
        <PathPicker
          path={localPath}
          label={tr('Browse local path for {0}', { 0: item.download.name })}
          files
          allowFolder
          {disabled}
          choose={onpathchange}
        />
      </div>
    {/if}
    <button
      type="button"
      disabled={disabled || (!item.receipt_id && !localPath.trim())}
      onclick={onimport}
    >
      {tr('Import')}
    </button>
  {/if}
  {#if canLaunchManualImport}
    <button
      type="button"
      class="manual-import-btn"
      {disabled}
      aria-label={tr('Manual Import for {0}', { 0: item.download.name })}
      data-row-id={rowId}
      data-domain={domain}
      onclick={onmanualimport}
    >
      <ActivityIcon name="manual-import" size={14} />
      <span>{tr('Manual Import')}</span>
    </button>
  {/if}
  {@render clientControls(snapshot, item, clientName, disabled)}
</div>

<style>
  .queue-row-actions {
    display: flex;
    flex-wrap: wrap;
    gap: .4rem;
    align-items: center;
  }
  .untracked-import {
    display: grid;
    gap: .35rem;
    width: 100%;
  }
  .manual-import-btn {
    display: inline-flex;
    align-items: center;
    gap: .3rem;
  }
</style>
