<script lang="ts">
  import type { SnapshotReport } from './api.generated';
  import { useTranslation } from './i18n';

  const tr = useTranslation();
  let { report }: { report: SnapshotReport } = $props();
</script>

<section>
  <h2>{tr('Snapshot reconciliation')}</h2>
  <p>{report.application} · {tr('Schema')} {report.schema_version} · {tr('Fingerprint')} <code>{report.fingerprint}</code></p>
  <p>{tr('Dry run')}: {report.dry_run ? tr('Yes') : tr('No')} · {tr('Applied')}: {report.applied ? tr('Yes') : tr('No')}</p>
  <dl>
    <dt>{tr('Mapped')}</dt><dd>{report.mapped}</dd>
    <dt>{tr('Duplicates')}</dt><dd>{report.duplicates}</dd>
    <dt>{tr('Metadata backfilled')}</dt><dd>{report.metadata_backfilled}</dd>
    <dt>{tr('Blocking conflicts')}</dt><dd>{report.conflicts}</dd>
    <dt>{tr('Missing file records')}</dt><dd>{report.missing_file_records}</dd>
    <dt>{tr('Unsupported entries')}</dt><dd>{report.unsupported.length}</dd>
  </dl>
  <p>{tr('Missing file records are references missing from the source database. Files on disk were not checked.')}</p>
  <p>{report.policy}</p>
  {#if report.unsupported.length}
    <div class="scroll">
      <table>
        <caption>{tr('Unsupported tables and settings')}</caption>
        <thead><tr><th>{tr('Table')}</th><th>{tr('Rows')}</th><th>{tr('Columns')}</th></tr></thead>
        <tbody>
          {#each report.unsupported as item}
            <tr><td>{item.table}</td><td>{item.rows}</td><td>{item.columns.join(', ') || '—'}</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
  {#if report.provider_conflicts.length}
    <div class="scroll">
      <table>
        <caption>{tr('Provider conflicts')}</caption>
        <thead><tr><th>{tr('Table')}</th><th>{tr('Source ID')}</th><th>{tr('Reason')}</th><th>{tr('Candidates')}</th><th>{tr('Blocking')}</th></tr></thead>
        <tbody>
          {#each report.provider_conflicts as item}
            <tr><td>{item.table}</td><td>{item.source_id}</td><td>{item.reason}</td><td>{item.candidates}</td><td>{item.blocking ? tr('Yes') : tr('No')}</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</section>

<style>
  section { overflow-wrap: anywhere; }
  dl { display: grid; grid-template-columns: auto 1fr; gap: .25rem 1rem; }
  dd { margin: 0; font-variant-numeric: tabular-nums; }
  .scroll { overflow-x: auto; }
  caption { text-align: left; font-weight: bold; }
</style>
