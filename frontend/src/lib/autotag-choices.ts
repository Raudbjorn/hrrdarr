import { listCollections, listLanguages, listQualityProfiles, listRootFolders, listTags, type Result } from './api.ts';
import type { AutoTagCondition, MediaDomain } from './api.generated';

/** One selectable value. `value` is the text form a rule draft stores. */
export type Choice = { value: string; label: string };
type Implementation = AutoTagCondition['implementation'];

/** Conditions chosen from what this server has configured instead of typed as IDs or paths. */
export const PICKERS: Readonly<Partial<Record<Implementation, { label: string; empty: string }>>> = {
  quality_profile: { label: 'Quality profiles', empty: 'No quality profiles exist.' },
  original_language: { label: 'Languages', empty: 'No languages are available.' },
  collection: { label: 'Collections', empty: 'No collections exist yet.' },
  tag: { label: 'Tags', empty: 'No tags exist yet.' },
  root_folder: { label: 'Root folder', empty: 'No root folders exist.' },
};
export const pickerFor = (implementation: string) => PICKERS[implementation as Implementation];

const MAX_CHOICES = 10_000;
const COLLECTION_PAGE = 200;
const INVALID = 'the server sent an invalid list.';

async function pages<T>(fetchPage: (offset: number) => Promise<Result<{ items: T[]; total: number }>>): Promise<Result<T[]>> {
  const out: T[] = [];
  for (;;) {
    const page = await fetchPage(out.length);
    if (!page.ok) return page;
    const { items, total } = page.data ?? {};
    if (!Array.isArray(items) || !Number.isSafeInteger(total)) return { ok: false, error: INVALID };
    out.push(...items);
    if (out.length >= total) return { ok: true, data: out };
    // An incomplete list would present existing entries as unavailable.
    if (!items.length || total > MAX_CHOICES) return { ok: false, error: 'the list is incomplete.' };
  }
}

/** Every choice of a picker for one library domain. */
export async function loadChoices(domain: MediaDomain, implementation: string): Promise<Result<Choice[]>> {
  const map = <T>(result: Result<T[]>, choice: (row: T) => Choice): Result<Choice[]> => {
    if (!result.ok) return result;
    if (!Array.isArray(result.data)) return { ok: false, error: INVALID };
    const data = result.data.map(choice);
    // The choices are rendered as a keyed list.
    return new Set(data.map(c => c.value)).size === data.length ? { ok: true, data } : { ok: false, error: INVALID };
  };
  switch (implementation) {
    case 'quality_profile': return map(await pages(offset => listQualityProfiles(domain, offset)), p => ({ value: String(p.id), label: p.name }));
    case 'root_folder': return map(await pages(offset => listRootFolders(domain, offset)), r => ({ value: r.path, label: r.path }));
    case 'original_language': {
      const languages = await listLanguages(domain);
      // Negative IDs ("Any", "Original") are search preferences, not a title's language.
      return map(languages.ok && Array.isArray(languages.data) ? { ok: true, data: languages.data.filter(l => l.value >= 0) } : languages,
        l => ({ value: String(l.value), label: l.label }));
    }
    case 'collection': {
      const collections = await pages(offset => listCollections({ limit: COLLECTION_PAGE, offset }));
      // Rules match collections by TMDb ID; one without it can never match.
      return map(collections.ok ? { ok: true, data: collections.data.filter(c => c.tmdb_id !== null) } : collections,
        c => ({ value: String(c.tmdb_id), label: c.title }));
    }
    case 'tag': return map(await listTags(domain), t => ({ value: String(t.id), label: t.label }));
    default: return { ok: false, error: 'this condition has no list of choices.' };
  }
}

/** The label of a value: its name, or the value itself while the list is unknown or lacks it. */
export function choiceLabel(implementation: string, value: string, choices: readonly Choice[] | undefined): string {
  const text = implementation === 'root_folder' ? value : `ID ${value}`;
  return choices ? choices.find(c => c.value === value)?.label ?? `Unavailable: ${text}` : text;
}

/**
 * The options to offer: everything that exists plus the rule's saved and current values. A deleted
 * profile stays visible, and can be selected again after it was unticked.
 */
export function offeredChoices(implementation: string, choices: readonly Choice[] | undefined, ...kept: readonly string[][]): Choice[] {
  const known = choices ?? [];
  return [...known, ...[...new Set(kept.flat())].filter(value => value !== '' && !known.some(c => c.value === value))
    .map(value => ({ value, label: choiceLabel(implementation, value, choices) }))];
}
