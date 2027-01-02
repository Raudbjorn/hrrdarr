import type { MediaDomain } from './api.generated';

export type SemanticTone = 'complete' | 'missing' | 'queued' | 'warning' | 'info' | 'muted';

export interface ChartSeriesStyle {
  readonly symbol: string;
  readonly pattern: 'solid' | 'diagonal' | 'vertical' | 'cross' | 'dots' | 'horizontal';
  readonly impairedLight: string;
  readonly impairedDark: string;
}

/**
 * Colorblind-safe (Okabe-Ito derived) chart tokens paired with distinct hatch patterns and symbols
 * so Statistics charts remain distinguishable without relying on red/green hue discrimination.
 */
export const CHART_SERIES_STYLES: readonly ChartSeriesStyle[] = [
  {
    symbol: '■',
    pattern: 'solid',
    impairedLight: '#005a9c',
    impairedDark: '#56b4e9',
  },
  {
    symbol: '▲',
    pattern: 'diagonal',
    impairedLight: '#c44601',
    impairedDark: '#ff9b54',
  },
  {
    symbol: '●',
    pattern: 'vertical',
    impairedLight: '#7b2cbf',
    impairedDark: '#d6a2ff',
  },
  {
    symbol: '◆',
    pattern: 'cross',
    impairedLight: '#007a5a',
    impairedDark: '#4dd6b0',
  },
  {
    symbol: '★',
    pattern: 'dots',
    impairedLight: '#9a5200',
    impairedDark: '#f5c242',
  },
  {
    symbol: '○',
    pattern: 'horizontal',
    impairedLight: '#475569',
    impairedDark: '#cbd5e1',
  },
];

export function chartSeriesStyle(index: number): ChartSeriesStyle {
  return CHART_SERIES_STYLES[((index % CHART_SERIES_STYLES.length) + CHART_SERIES_STYLES.length) % CHART_SERIES_STYLES.length];
}

export function isColorImpairedFor(
  domains: readonly MediaDomain[] | undefined,
  domain?: MediaDomain,
): boolean {
  if (!domains || domains.length === 0) return false;
  return domain ? domains.includes(domain) : true;
}

export function downloadStatusTone(status: string, completed = false): SemanticTone {
  if (completed) return 'complete';
  switch (status.toLowerCase()) {
    case 'completed':
    case 'succeeded':
      return 'complete';
    case 'failed':
    case 'error':
      return 'missing';
    case 'warning':
    case 'paused':
      return 'warning';
    case 'queued':
      return 'queued';
    case 'downloading':
    case 'running':
      return 'info';
    default:
      return 'muted';
  }
}
