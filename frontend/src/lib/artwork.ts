// Paths for the shared artwork route. A path names a provider identity and a cover type only;
// the server chooses local title-folder artwork or its validated cache of the provider image.
export type ArtworkKind = 'movie' | 'series' | 'collection' | 'person';
export type TitleCover = 'poster' | 'fanart' | 'banner' | 'logo' | 'clearlogo' | 'landscape';

const TITLE_COVERS: readonly string[] = ['poster', 'fanart', 'banner', 'logo', 'clearlogo', 'landscape'];

/** `null` for an unsafe identity or a cover the kind cannot have; people have only headshots. */
export function artworkPath(kind: 'person', id: number | null | undefined, cover?: 'headshot'): string | null;
export function artworkPath(kind: Exclude<ArtworkKind, 'person'>, id: number | null | undefined, cover: TitleCover): string | null;
export function artworkPath(kind: ArtworkKind, id: number | null | undefined, cover: string = 'headshot'): string | null {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 1) return null;
  const valid = kind === 'person' ? cover === 'headshot'
    : ['movie', 'series', 'collection'].includes(kind) && TITLE_COVERS.includes(cover);
  return valid ? `/api/v1/artwork/${kind}/${id}/${cover}` : null;
}

/**
 * Identifies one load attempt of `path`. A failed load is remembered per attempt, so a caller
 * that bumps `attempt` (after a refresh may have recorded new sources) retries a path that
 * failed before instead of keeping its fallback.
 */
export function artworkAttemptKey(path: string | null, attempt: number): string | null {
  return path === null ? null : `${attempt} ${path}`;
}

/** The small copy of a poster or headshot, about twice its size on these pages. */
export const thumbnailPath = (path: string | null): string | null =>
  path?.replace(/^(\/api\/v1\/artwork\/[a-z]+\/\d+)\/(?:poster|headshot)$/, '$1/thumbnail') ?? null;
