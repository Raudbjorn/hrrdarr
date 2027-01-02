<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import { formatSeconds } from '../../lib/instant';
  import { formatBytes } from '../../lib/backup-view';
  import type { LogCatalog, LogFileEntry } from '../../lib/api.generated';

  const tr = useTranslation();

  let {
    stream,
    catalog,
    selectedFile,
    busy = false,
    onread,
    ondownload,
  }: {
    stream: 'application' | 'update';
    catalog: LogCatalog;
    selectedFile: string;
    busy?: boolean;
    onread: (filename: string) => void;
    ondownload: (filename: string) => void;
  } = $props();

  const entries = $derived.by<Array<LogFileEntry & { sizeKnown: boolean }>>(() => {
    if (Array.isArray(catalog.files) && catalog.files.length > 0) {
      return catalog.files.map((entry) => ({ ...entry, sizeKnown: true }));
    }
    return [
      {
        filename: catalog.filename,
        last_write: catalog.last_write ?? 0,
        size_bytes: 0,
        rotated: false,
        sizeKnown: false,
      },
    ];
  });

  const tableLabel = $derived(
    stream === 'update' ? tr('Update log files') : tr('Application log files'),
  );
</script>

<div class="log-files-wrap">
  <table aria-label={tableLabel}>
    <thead>
      <tr>
        <th scope="col">{tr('Filename')}</th>
        <th scope="col">{tr('Status')}</th>
        <th scope="col">{tr('Size')}</th>
        <th scope="col">{tr('Last written')}</th>
        <th scope="col">{tr('Actions')}</th>
      </tr>
    </thead>
    <tbody>
      {#each entries as entry (entry.filename)}
        <tr class:active-row={entry.filename === selectedFile}>
          <th scope="row"><code>{entry.filename}</code></th>
          <td data-label={tr('Status')}>
            <span class="file-badge" data-rotated={entry.rotated ? 'true' : 'false'}>
              {entry.rotated ? tr('Rotated') : tr('Active')}
            </span>
          </td>
          <td data-label={tr('Size')}>
            {entry.sizeKnown ? formatBytes(entry.size_bytes) : '—'}
          </td>
          <td data-label={tr('Last written')}>
            {entry.last_write > 0 ? formatSeconds(entry.last_write) : tr('Unknown')}
          </td>
          <td data-label={tr('Actions')}>
            <div class="row-actions">
              <button
                type="button"
                disabled={busy}
                aria-pressed={entry.filename === selectedFile}
                aria-label={tr('View {0}', { 0: entry.filename })}
                onclick={() => onread(entry.filename)}
              >
                {tr('View')}
              </button>
              <button
                type="button"
                disabled={busy}
                aria-label={tr('Download {0}', { 0: entry.filename })}
                onclick={() => ondownload(entry.filename)}
              >
                {tr('Download')}
              </button>
            </div>
          </td>
        </tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .log-files-wrap {
    overflow-x: auto;
    margin: 0.75rem 0;
  }
  table {
    width: 100%;
    max-width: 60rem;
    border-collapse: collapse;
    text-align: left;
  }
  th,
  td {
    border-bottom: 1px solid var(--line, #cbd5de);
    padding: 0.5rem 0.6rem;
    overflow-wrap: anywhere;
    font-variant-numeric: tabular-nums;
  }
  .active-row th {
    border-left: 3px solid var(--link, #245ba8);
  }
  .file-badge {
    display: inline-block;
    padding: 0.1rem 0.5rem;
    border-radius: 999px;
    font-size: 0.8rem;
    font-weight: 600;
    border: 1px solid var(--line, #98a9b8);
  }
  .file-badge[data-rotated='false'] {
    border-color: var(--link, #245ba8);
    color: var(--link, #245ba8);
  }
  .row-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.35rem;
  }
  @media (max-width: 48rem) {
    table,
    tbody,
    tr,
    th,
    td {
      display: block;
    }
    thead {
      position: absolute;
      clip-path: inset(50%);
      width: 1px;
      overflow: hidden;
    }
    th,
    td {
      border: 0;
      padding: 0.2rem 0;
    }
    tr {
      padding-block: 0.55rem;
      border-top: 1px solid var(--line, #cbd5de);
    }
    td {
      display: grid;
      grid-template-columns: 7rem 1fr;
      align-items: center;
    }
    td::before {
      content: attr(data-label);
      font-weight: 600;
    }
  }
</style>
