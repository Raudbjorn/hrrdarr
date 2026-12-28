import test from 'node:test';
import assert from 'node:assert/strict';
import { artworkAttemptKey, artworkPath, thumbnailPath } from '../src/lib/artwork.ts';

test('artwork paths name a safe provider identity and a cover the kind can have', () => {
  assert.equal(artworkPath('movie', 603, 'poster'), '/api/v1/artwork/movie/603/poster');
  assert.equal(artworkPath('series', 81189, 'fanart'), '/api/v1/artwork/series/81189/fanart');
  assert.equal(artworkPath('collection', 2344, 'poster'), '/api/v1/artwork/collection/2344/poster');
  assert.equal(artworkPath('person', 6384), '/api/v1/artwork/person/6384/headshot');
  assert.equal(artworkPath('collection', null, 'poster'), null);
  for (const id of [0, -1, 1.5, NaN, Infinity, 9007199254740992, undefined, '7']) assert.equal(artworkPath('movie', id, 'poster'), null);
  // Covers are a closed set: nothing a caller passes can add a path segment or a query.
  assert.equal(artworkPath('person', 1, 'poster'), null);
  assert.equal(artworkPath('movie', 1, 'headshot'), null);
  assert.equal(artworkPath('movie', 1, '../poster'), null);
  assert.equal(artworkPath('movie', 1, 'poster?x=1'), null);
  assert.equal(artworkPath('episode', 1, 'poster'), null);
});

test('a failed artwork load is remembered per attempt, so a later attempt retries the same path', () => {
  const path = '/api/v1/artwork/collection/2344/poster';
  const failed = artworkAttemptKey(path, 0);
  assert.equal(artworkAttemptKey(path, 0), failed);
  // A refresh bumps the attempt: the same path no longer matches the remembered failure.
  assert.notEqual(artworkAttemptKey(path, 1), failed);
  assert.notEqual(artworkAttemptKey('/api/v1/artwork/movie/603/poster', 0), failed);
  assert.equal(artworkAttemptKey(null, 3), null);
});

test('only posters and headshots have a small copy', () => {
  assert.equal(thumbnailPath('/api/v1/artwork/movie/603/poster'), '/api/v1/artwork/movie/603/thumbnail');
  assert.equal(thumbnailPath('/api/v1/artwork/person/6384/headshot'), '/api/v1/artwork/person/6384/thumbnail');
  assert.equal(thumbnailPath('/api/v1/artwork/movie/603/fanart'), '/api/v1/artwork/movie/603/fanart');
  assert.equal(thumbnailPath(null), null);
});
