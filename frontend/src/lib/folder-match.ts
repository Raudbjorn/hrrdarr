import type { LookupResult, MediaDomain } from './api.generated';

/** What a library folder's name says about its title. */
export type FolderIdentity = {
  /** Title and year as a catalogue search term, without ID tags. */
  readonly term: string;
  readonly title: string;
  readonly year: number | null;
  /** Catalogue ID terms the folder names, for example `tmdb:603`. */
  readonly ids: readonly string[];
};

const ID_TAG = /[[{(]\s*(tvdb|tmdb|imdb)(?:id)?\s*[-=:]\s*(tt\d{7,10}|\d{1,10})\s*[\]})]/gi;
const YEAR = /^(.*\S)\s*\((\d{4})\)\s*$/;

/** Folder names follow `Title (Year)`, optionally with `{tmdb-603}`-style tags. */
export function folderIdentity(name: string, domain: MediaDomain): FolderIdentity {
  const ids: string[] = [];
  const bare = name.replace(ID_TAG, (_, source: string, id: string) => {
    const key = source.toLowerCase();
    // The TV catalogue is searched by TVDB ID only; the movie catalogue by TMDB or IMDb ID.
    const usable = domain === 'tv' ? key === 'tvdb' : key !== 'tvdb';
    if (usable && (key === 'imdb') === id.toLowerCase().startsWith('tt')) ids.push(`${key}:${id.toLowerCase()}`);
    return ' ';
  }).replace(/\s+/g, ' ').trim();
  const match = YEAR.exec(bare);
  const year = match ? Number(match[2]) : null;
  if (!match || year === null || year < 1870 || year > 2199) return { term: bare || name, title: bare || name, year: null, ids };
  return { term: bare, title: match[1]!, year, ids };
}

/** Folder names drop characters a file system refuses, so only letters and digits compare. */
function comparable(title: string): string {
  return title.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase().replace(/&/g, 'and').replace(/[^\p{L}\p{N}]/gu, '');
}

/** A unique result matching every ID or the exact title and year, or null when a person has to choose. */
export function certainMatch(folder: FolderIdentity, results: readonly LookupResult[]): LookupResult | null {
  if (folder.ids.length) {
    // Never let one ID overrule another or fall back to a similarly named title.
    const item = results.length === 1 ? results[0] : null;
    if (!item) return null;
    const key = item.media_type === 'tv' ? 'tvdb' : 'tmdb';
    return folder.ids.every(id => id === `${key}:${item.external_id}` || id === `imdb:${item.imdb_id}`) ? item : null;
  }
  const title = comparable(folder.title);
  if (folder.year === null || !title) return null;
  const exact = results.filter(result => result.year === folder.year && comparable(result.title) === title);
  return exact.length === 1 ? exact[0]! : null;
}
