<script lang="ts">
  import { previewSnapshot } from './api';
  import type { SnapshotApplication, SnapshotReport } from './api.generated';
  import SnapshotReportView from './SnapshotReport.svelte';
  import { useTranslation } from './i18n';

  const tr = useTranslation();
  let { application }: { application: SnapshotApplication } = $props();
  let files = $state<FileList>();
  let providers = $state(false);
  let busy = $state(false);
  let report = $state.raw<SnapshotReport>();
  let error = $state('');

  function clear() {
    report = undefined;
    error = '';
  }

  async function preview() {
    if (busy || !files?.[0]) return;
    clear();
    busy = true;
    const result = await previewSnapshot(application, files[0], providers);
    busy = false;
    if (result.ok) report = result.data;
    else error = result.error;
  }
</script>

<details>
  <summary>{tr('Preview a {app} snapshot import', { app: application === 'sonarr' ? 'Sonarr' : 'Radarr' })}</summary>
  <p>{tr('Upload a consistent SQLite export, not a live database or ZIP. The backup may contain credentials. This dry run saves no changes.')}</p>
  <label>{tr('SQLite backup (up to 256 MiB)')} <input type="file" bind:files disabled={busy} onchange={clear} /></label>
  <label><input type="checkbox" bind:checked={providers} disabled={busy} onchange={clear} /> {tr('Include provider reconstruction')}</label>
  <button type="button" disabled={busy || !files?.length} onclick={preview}>{tr('Preview import')}</button>
  <div role="status">{busy ? tr('Checking snapshot…') : report ? tr('Dry run complete') : ''}</div>
  {#if error}<p role="alert">{error}</p>{/if}
  {#if report}<SnapshotReportView {report} />{/if}
</details>

<style>
  summary { cursor: pointer; }
  label { display: block; margin-block: .75rem; }
  input { max-width: 100%; }
</style>
