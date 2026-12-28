import test from 'node:test';
import assert from 'node:assert/strict';
import { certainMatch, folderIdentity } from '../src/lib/folder-match.ts';

const result = (title, year, external_id = 1) => ({ media_type: 'movies', external_id, title, year, imdb_id: null });

test('folder names give a title, a year and the IDs their catalogue accepts', () => {
  assert.deepEqual(folderIdentity('The Matrix (1999)', 'movies'), { term: 'The Matrix (1999)', title: 'The Matrix', year: 1999, ids: [] });
  assert.deepEqual(folderIdentity('The Matrix (1999) {tmdb-603}', 'movies'), { term: 'The Matrix (1999)', title: 'The Matrix', year: 1999, ids: ['tmdb:603'] });
  assert.deepEqual(folderIdentity('The Matrix (1999) [imdbid-tt0133093]', 'movies').ids, ['imdb:tt0133093']);
  assert.deepEqual(folderIdentity('Severance (2022) {tvdb-371980} {imdb-tt11280740}', 'tv').ids, ['tvdb:371980']);
  assert.deepEqual(folderIdentity('Severance {tmdb-95396}', 'tv').ids, []);
  assert.deepEqual(folderIdentity('Blade Runner 2049', 'movies'), { term: 'Blade Runner 2049', title: 'Blade Runner 2049', year: null, ids: [] });
  assert.equal(folderIdentity('Room (1408)', 'movies').year, null);
  assert.equal(folderIdentity('{tmdb-603}', 'movies').term, '{tmdb-603}');
});

test('only one exact title and year is chosen without a person', () => {
  const dune = folderIdentity('Dune (2021)', 'movies');
  assert.equal(certainMatch(dune, [result('Dune', 1984, 2), result('Dune', 2021, 3), result('Dune Drifter', 2021, 4)])?.external_id, 3);
  assert.equal(certainMatch(dune, [result('Dune', 2021, 3), result('Dune', 2021, 4)]), null);
  assert.equal(certainMatch(dune, [result('Dune', null)]), null);
  assert.equal(certainMatch(folderIdentity('Dune', 'movies'), [result('Dune', 2021)]), null);
  assert.equal(certainMatch(folderIdentity('Amelie & Co (2001)', 'movies'), [result('Amélie: and Co.', 2001, 5)])?.external_id, 5);
  assert.equal(certainMatch(folderIdentity('?? (2001)', 'movies'), [result('!!', 2001)]), null);
});

test('an ID lookup must be unique and agree with every tag', () => {
  const movie = { ...result('The Matrix', 1999, 603), imdb_id: 'tt0133093' };
  const folder = folderIdentity('The Matrix (1999) {tmdb-603} [IMDB-TT0133093]', 'movies');
  assert.equal(certainMatch(folder, [movie]), movie);
  assert.equal(certainMatch(folder, [movie, movie]), null);
  assert.equal(certainMatch(folder, [{ ...movie, imdb_id: 'tt0000001' }]), null);
  assert.equal(certainMatch(folder, [{ ...movie, external_id: 1 }]), null);
});
