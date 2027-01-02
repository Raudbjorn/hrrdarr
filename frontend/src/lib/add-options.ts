import { createWantedSearch, tvMetadataSource } from './api';
import type { MediaDomain, Provider, SeriesType, WantedKind, WantedSelection } from './api.generated';
import { searchBody } from './wanted-view';

export interface AddOptions {
  seriesType: SeriesType;
  seasonFolder: boolean;
  language: string;
  missing: boolean;
  cutoff: boolean;
  indexer: Provider | 'all' | null;
}

export function addOptions(): AddOptions {
  return {
    seriesType: 'standard', seasonFolder: true, language: '',
    missing: false, cutoff: false, indexer: null,
  };
}

// Creation has already succeeded. Never turn a secondary failure into a retry of the add.
export async function finishAdd(domain: MediaDomain, id: number, options: AddOptions, monitored: boolean) {
  const messages: string[] = [];
  if (domain === 'tv' && options.language) {
    const source = await tvMetadataSource(id);
    const saved = source.ok ? await tvMetadataSource(id, { revision: source.data.revision, language: options.language }) : source;
    if (!saved.ok) messages.push(`Metadata language not confirmed. Check TV metadata settings. ${saved.error}`);
  }
  if (monitored && options.indexer) {
    const selection: WantedSelection = domain === 'tv' ? { kind: 'series', series_id: id } : { kind: 'ids', ids: [id] };
    const kinds: WantedKind[] = [];
    if (options.missing) kinds.push('missing');
    if (domain === 'tv' && options.cutoff) kinds.push('cutoff');
    const explicitIndexer = options.indexer === 'all' ? null : options.indexer;
    for (const kind of kinds) {
      const input = searchBody(crypto.randomUUID(), kind, selection, explicitIndexer, { kind: 'default' });
      const result = await createWantedSearch(domain, input);
      const label = kind === 'missing' ? 'Missing' : 'Cutoff unmet';
      messages.push(result.ok ? `${label}: ${result.data.admitted} ${result.data.admitted === 1 ? 'search' : 'searches'} queued.` : `${label} search not confirmed. Check Activity before retrying. ${result.error}`);
    }
  }
  return messages.join(' ');
}
