<script lang="ts">
  import { chartSeriesStyle } from '../../lib/color-impaired';
  import { useTranslation } from '../../lib/i18n';

  const tr = useTranslation();

  export type BarEntry = {
    id?: string | number;
    label: string;
    value: number;
    valueLabel?: string;
    secondary?: string;
  };

  let {
    title,
    entries = [],
    maxBars = 8,
    showTable = false,
  }: {
    title: string;
    entries: BarEntry[];
    maxBars?: number;
    showTable?: boolean;
  } = $props();

  const positive = $derived(
    entries
      .map((entry, idx) => ({
        ...entry,
        key: entry.id !== undefined ? `id:${entry.id}` : `idx:${idx}:${entry.label}`,
      }))
      .filter((e) => e.value > 0)
      .sort((a, b) => b.value - a.value),
  );
  const totalVal = $derived(positive.reduce((sum, e) => sum + e.value, 0));
  const visible = $derived.by(() => {
    if (positive.length <= maxBars) return positive;
    const head = positive.slice(0, maxBars);
    const tail = positive.slice(maxBars);
    const otherValue = tail.reduce((sum, e) => sum + e.value, 0);
    return [
      ...head,
      {
        key: '__other__',
        label: tr('Other ({0} categories)', { 0: tail.length }),
        value: otherValue,
        valueLabel: String(otherValue),
      },
    ];
  });
  const maxVal = $derived(visible.reduce((m, e) => Math.max(m, e.value), 0));
</script>

<figure class="bar-card" aria-label={title}>
  <figcaption>{title}</figcaption>
  {#if visible.length === 0}
    <p class="empty">{tr('No chart data recorded.')}</p>
  {:else}
    <ul class="bars" aria-label={`${title} ${tr('bar chart')}`}>
      {#each visible as item, index (item.key)}
        {@const style = chartSeriesStyle(index)}
        {@const pct = maxVal > 0 ? Math.max(2, Math.round((item.value / maxVal) * 100)) : 0}
        {@const share = totalVal > 0 ? Math.round((item.value / totalVal) * 1000) / 10 : 0}
        <li class="bar-row">
          <div class="bar-meta">
            <span class="bar-label">{item.label}</span>
            <span class="bar-value">
              {item.valueLabel ?? String(item.value)} ({share}%){item.secondary ? ` · ${item.secondary}` : ''}
            </span>
          </div>
          <div class="bar-track" aria-hidden="true">
            <div class="bar-fill" data-pattern={style.pattern} style:--light={style.impairedLight} style:--dark={style.impairedDark} style={`width:${pct}%`}></div>
          </div>
        </li>
      {/each}
    </ul>

    {#if showTable}
      <details class="fallback">
        <summary>{tr('Data table:')} {title}</summary>
        <table aria-label={`${title} ${tr('data table')}`}>
          <thead>
            <tr>
              <th scope="col">{tr('Category')}</th>
              <th scope="col">{tr('Value')}</th>
              <th scope="col">{tr('Share')}</th>
            </tr>
          </thead>
          <tbody>
            {#each positive as item (item.key)}
              {@const share = totalVal > 0 ? Math.round((item.value / totalVal) * 1000) / 10 : 0}
              <tr>
                <th scope="row">{item.label}</th>
                <td>{item.valueLabel ?? String(item.value)}</td>
                <td>{share}%</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </details>
    {/if}
  {/if}
</figure>

<style>
  .bar-card {
    margin: 0;
    padding: 0.85rem;
    border: 1px solid var(--line, #cbd5de);
    border-radius: 6px;
    min-width: 0;
  }
  figcaption {
    font-weight: 650;
    margin-bottom: 0.65rem;
  }
  .empty {
    margin: 0;
    color: var(--muted, #485f72);
    font-size: 0.9rem;
  }
  .bars {
    list-style: none;
    padding: 0;
    margin: 0;
    display: grid;
    gap: 0.55rem;
  }
  .bar-row {
    display: grid;
    gap: 0.2rem;
  }
  .bar-meta {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 0.25rem 0.75rem;
    font-size: 0.88rem;
  }
  .bar-label {
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .bar-value {
    font-variant-numeric: tabular-nums;
    color: var(--muted, #485f72);
  }
  .bar-track {
    height: 0.65rem;
    border-radius: 999px;
    background: var(--line, #dce3e9);
    overflow: hidden;
  }
  .bar-fill {
    height: 100%;
    border-radius: 999px;
    background: var(--link, #245ba8);
  }
  .fallback {
    margin-top: 0.65rem;
    border-top: 1px solid var(--line, #d7e0e7);
    padding-top: 0.35rem;
  }
  .fallback summary {
    cursor: pointer;
    font-size: 0.86rem;
    font-weight: 600;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    margin-top: 0.4rem;
    font-size: 0.86rem;
  }
  th,
  td {
    padding: 0.3rem 0.4rem;
    border-bottom: 1px solid var(--line, #d7e0e7);
    text-align: end;
    font-variant-numeric: tabular-nums;
  }
  th:first-child {
    text-align: start;
  }
</style>
