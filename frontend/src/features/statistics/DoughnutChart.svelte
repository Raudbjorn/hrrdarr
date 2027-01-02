<script lang="ts">
  import { chartSeriesStyle } from '../../lib/color-impaired';
  import { useTranslation } from '../../lib/i18n';

  const tr = useTranslation();

  export type ChartSlice = {
    id?: string | number;
    label: string;
    value: number;
    detail?: string;
  };

  let {
    title,
    unit = 'items',
    slices = [],
    showTable = true,
  }: {
    title: string;
    unit?: string;
    slices: ChartSlice[];
    showTable?: boolean;
  } = $props();

  const PALETTE = [
    '#1d5fa7',
    '#0f766e',
    '#b45309',
    '#7c3aed',
    '#be123c',
    '#15803d',
    '#0369a1',
    '#9333ea',
  ];

  let activeIndex = $state<number | null>(null);
  let tableOpen = $state(false);

  const nonZero = $derived(slices.filter((s) => s.value > 0));
  const total = $derived(nonZero.reduce((sum, s) => sum + s.value, 0));

  const radius = 58;
  const circumference = 2 * Math.PI * radius;

  const segments = $derived.by(() => {
    let offset = 0;
    return nonZero.map((slice, index) => {
      const fraction = total > 0 ? slice.value / total : 0;
      const length = fraction * circumference;
      const segment = {
        ...slice,
        key: slice.id !== undefined ? `id:${slice.id}` : `idx:${index}:${slice.label}`,
        index,
        style: chartSeriesStyle(index),
        color: PALETTE[index % PALETTE.length],
        fraction,
        pct: Math.round(fraction * 1000) / 10,
        dashArray: `${Math.max(0, length - 1.5)} ${circumference}`,
        dashOffset: -offset,
      };
      offset += length;
      return segment;
    });
  });

  const active = $derived(activeIndex !== null ? segments[activeIndex] ?? null : null);
  const summaryText = $derived(
    segments.map((s) => `${s.label}: ${s.value} (${s.pct}%)`).join(', '),
  );
</script>

<figure class="doughnut-card" aria-label={title}>
  <figcaption>{title}</figcaption>
  {#if total === 0}
    <p class="empty">{tr('No chart data recorded.')}</p>
  {:else}
    <div class="chart-layout">
      <svg
        viewBox="0 0 160 160"
        width="156"
        height="156"
        role="img"
        aria-label={`${title}: ${summaryText}`}
      >
        <title>{title}</title>
        <desc>{summaryText}</desc>
        <circle class="ring-bg" cx="80" cy="80" r={radius} fill="none" stroke-width="24" />
        {#each segments as seg (seg.key)}
          <circle
            cx="80"
            cy="80"
            r={radius}
            fill="none"
            stroke={seg.color}
            stroke-width={activeIndex === seg.index ? 28 : 24}
            stroke-dasharray={seg.dashArray}
            stroke-dashoffset={seg.dashOffset}
            transform="rotate(-90 80 80)"
            class="slice" style:--light={seg.style.impairedLight} style:--dark={seg.style.impairedDark}
          />
        {/each}
        <text x="80" y="76" text-anchor="middle" class="center-total">
          {active ? active.value : total}
        </text>
        <text x="80" y="94" text-anchor="middle" class="center-unit">
          {active ? `${active.pct}%` : unit}
        </text>
      </svg>

      <ul class="legend" aria-label={tr('{0} legend', { 0: title })}>
        {#each segments as seg (seg.key)}
          <li>
            <button
              type="button"
              class="legend-item"
              aria-pressed={activeIndex === seg.index}
              onmouseenter={() => (activeIndex = seg.index)}
              onmouseleave={() => (activeIndex = null)}
              onfocus={() => (activeIndex = seg.index)}
              onblur={() => (activeIndex = null)}
              onclick={() => (activeIndex = activeIndex === seg.index ? null : seg.index)}
            >
              <span class="swatch" style:--light={seg.style.impairedLight} style:--dark={seg.style.impairedDark} style:--normal={seg.color} aria-hidden="true"></span>
              <span class="chart-symbol" aria-hidden="true">{seg.style.symbol}</span>
              <span class="legend-label">{seg.label}</span>
              <span class="legend-value">
                {seg.value} ({seg.pct}%){seg.detail ? ` · ${seg.detail}` : ''}
              </span>
            </button>
          </li>
        {/each}
      </ul>
    </div>

    {#if showTable}
      <details bind:open={tableOpen} class="fallback">
        <summary>{tr('Data table:')} {title}</summary>
        <table aria-label={`${title} ${tr('data table')}`}>
          <thead>
            <tr>
              <th scope="col">{tr('Category')}</th>
              <th scope="col">{tr('Count')}</th>
              <th scope="col">{tr('Share')}</th>
            </tr>
          </thead>
          <tbody>
            {#each segments as seg (seg.key)}
              <tr>
                <th scope="row">{seg.label}</th>
                <td>{seg.value}</td>
                <td>{seg.pct}%</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </details>
    {/if}
  {/if}
</figure>

<style>
  .doughnut-card {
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
  .chart-layout {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.9rem;
  }
  svg {
    flex-shrink: 0;
  }
  .ring-bg {
    stroke: var(--line, #dce3e9);
  }
  .slice {
    transition: stroke-width 120ms ease;
  }
  .center-total {
    font-size: 1.3rem;
    font-weight: 700;
    fill: var(--ink, #243746);
  }
  .center-unit {
    font-size: 0.72rem;
    fill: var(--muted, #485f72);
  }
  .legend {
    list-style: none;
    padding: 0;
    margin: 0;
    display: grid;
    gap: 0.3rem;
    flex: 1 1 11rem;
    min-width: 0;
  }
  .legend-item {
    width: 100%;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.45rem;
    padding: 0.3rem 0.45rem;
    text-align: left;
    font-size: 0.88rem;
  }
  .swatch {
    background:var(--normal);
    width: 0.8rem;
    height: 0.8rem;
    border-radius: 2px;
    flex-shrink: 0;
    border: 1px solid var(--ink, #243746);
  }
  .legend-label {
    font-weight: 600;
    margin-right: auto;
    overflow-wrap: anywhere;
  }
  .legend-value {
    font-variant-numeric: tabular-nums;
    color: var(--muted, #485f72);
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
