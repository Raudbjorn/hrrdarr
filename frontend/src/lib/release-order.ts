import type { MediaDomain, NamedHistoryEvent } from './api.generated';
import {
  decodeIndexerFlags,
  historyRank,
  matchReleaseHistory,
  releaseLanguages,
  resolveReleaseProtocol,
  type ReleaseOffer,
} from './release-filters.ts';

export const columns = [
  'Best match',
  'Title',
  'Protocol',
  'Quality',
  'Languages',
  'Score',
  'Indexer flags',
  'History',
  'Age',
  'Size',
  'Seeders',
  'Indexer',
  'Rejections',
] as const;
export type Column = typeof columns[number];

export interface OfferCompareContext {
  domain?: MediaDomain;
  history?: readonly NamedHistoryEvent[];
}

function dispositionRank(disposition: string): number {
  if (disposition === 'accept') return 0;
  if (disposition === 'delay') return 1;
  return 2;
}

export function compareOffers(
  a: ReleaseOffer,
  b: ReleaseOffer,
  column: Column,
  ctx: OfferCompareContext = {},
): number {
  const x = a.decision;
  const y = b.decision;
  switch (column) {
    case 'Title':
      return (a.metadata.title ?? '').localeCompare(b.metadata.title ?? '');
    case 'Protocol':
      return resolveReleaseProtocol(a).localeCompare(resolveReleaseProtocol(b));
    case 'Indexer':
      return (a.indexer_name ?? a.indexer).localeCompare(b.indexer_name ?? b.indexer);
    case 'Quality':
      return (
        (y.preference?.[0][0][0] ?? -1) - (x.preference?.[0][0][0] ?? -1) ||
        (x.parsed?.quality_name ?? '').localeCompare(y.parsed?.quality_name ?? '')
      );
    case 'Languages':
      return releaseLanguages(a).join(', ').localeCompare(releaseLanguages(b).join(', '));
    case 'Score':
      return (y.custom_formats?.score ?? 0) - (x.custom_formats?.score ?? 0);
    case 'Indexer flags': {
      const aFlags = decodeIndexerFlags(x.indexer_flags, ctx.domain);
      const bFlags = decodeIndexerFlags(y.indexer_flags, ctx.domain);
      return bFlags.length - aFlags.length || aFlags.join(', ').localeCompare(bFlags.join(', '));
    }
    case 'History': {
      const aHist = matchReleaseHistory(a.metadata.title, ctx.history);
      const bHist = matchReleaseHistory(b.metadata.title, ctx.history);
      return historyRank(bHist) - historyRank(aHist) || aHist.label.localeCompare(bHist.label);
    }
    case 'Age':
      return Date.parse(b.metadata.published_at) - Date.parse(a.metadata.published_at);
    case 'Size':
      return (b.metadata.size_bytes ?? 0) - (a.metadata.size_bytes ?? 0);
    case 'Seeders':
      return (b.metadata.seeders ?? -1) - (a.metadata.seeders ?? -1);
    case 'Rejections':
      return (
        dispositionRank(x.disposition) - dispositionRank(y.disposition) ||
        x.reasons.length - y.reasons.length
      );
  }
  const eligible = Number(y.disposition === 'accept') - Number(x.disposition === 'accept');
  if (eligible) return eligible;
  if (!x.preference || !y.preference) {
    return Number(!!y.preference) - Number(!!x.preference) || compareOffers(a, b, 'Score', ctx);
  }
  // Mirror Rust's tuple ordering, followed by the ascending command fingerprint.
  const [left, tie] = x.preference;
  const [right, other] = y.preference;
  for (let i = 0; i < 4; i++) if (left[0][i] !== right[0][i]) return right[0][i] - left[0][i];
  for (let i = 1; i < left.length; i++) if (left[i] !== right[i]) return Number(right[i]) - Number(left[i]);
  return tie.localeCompare(other);
}
