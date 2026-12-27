import test from 'node:test';
import assert from 'node:assert/strict';
import { chooseProfile, cleanEndpoint, clientDraft, connectionProblem, folderName, folderProblem, freeName, indexerDraft, testSummary, withDefaults } from '../src/lib/setup-draft.ts';

const blank = { username: '', password: '', apiKey: '' };

test('addresses accept what people paste and reject embedded secrets', () => {
  assert.equal(cleanEndpoint(' localhost:8080/ '), 'http://localhost:8080');
  assert.equal(cleanEndpoint('https://nas.example/sabnzbd//'), 'https://nas.example/sabnzbd');
  for (const bad of ['', '   ', 'ftp://host', 'http://user:pw@host', 'http://host/api?apikey=1', 'http://']) assert.equal(cleanEndpoint(bad), null, bad);
});

test('client drafts cover only the chosen libraries with separate categories', () => {
  const both = clientDraft('qbittorrent', 'localhost:8080', { ...blank, username: 'me', password: ' pw ' }, ['tv', 'movies']);
  assert.equal(both.input.enabled, true);
  assert.notEqual(both.input.settings.tv.category, both.input.settings.movies.category);
  // Passwords may legitimately begin or end with a space.
  assert.deepEqual(both.input.credentials, { kind: 'username_password', username: 'me', password: ' pw ' });
  const films = clientDraft('transmission', 'localhost:9091/transmission', blank, ['movies']);
  assert.equal(films.input.settings.tv, null);
  assert.equal(films.input.credentials, null);
  assert.equal(films.input.settings.movies.placement.strategy, 'category');
});

test('incomplete logins are explained before anything is sent', () => {
  assert.match(clientDraft('sabnzbd', 'localhost:8080', blank, ['tv']).problem, /API key/);
  assert.match(clientDraft('nzbget', 'localhost:6789', { ...blank, username: 'x' }, ['tv']).problem, /both/);
  assert.match(clientDraft('nzbget', '', blank, ['tv']).problem, /address/);
  assert.match(indexerDraft('torznab', 'x', 'http://h/api?apikey=1', '', ['tv']).problem, /without the API key/);
  assert.match(indexerDraft('torznab', ' ', 'http://h/api', '', ['tv']).problem, /name/);
});

test('indexer drafts carry categories only for the chosen libraries', () => {
  const { input } = indexerDraft('torznab', ' Mine ', 'localhost:9696/1/api', ' key ', ['tv']);
  assert.equal(input.name, 'Mine');
  assert.ok(input.settings.tv.categories.includes(5040));
  assert.equal(input.settings.movies, null);
  assert.deepEqual(input.credentials, { kind: 'api_key', api_key: 'key' });
});

test('names stay unique without regard to case', () => {
  assert.equal(freeName('Torznab', []), 'Torznab');
  assert.equal(freeName('Torznab', ['torznab', 'Torznab 2']), 'Torznab 3');
});

test('the saved profile wins, then the recommended one, then any', () => {
  const profiles = [{ id: 1, name: 'Any' }, { id: 6, name: 'HD - 720p/1080p' }];
  assert.equal(chooseProfile(profiles, 1), 1);
  assert.equal(chooseProfile(profiles, 99), 6);
  assert.equal(chooseProfile(profiles.slice(0, 1)), 1);
  assert.equal(chooseProfile([]), null);
});

test('defaults change only the wizard fields and leave the input alone', () => {
  const view = { layout: 'posters', limit: 50, sort: 'year', descending: true, filters: ['x'] };
  const saved = { revision: 3, certification_country: 'is', library: { default_domain: 'tv', tv: { ...view, root_folder_id: 9 }, movies: view } };
  const before = structuredClone(saved);
  const next = withDefaults(saved, { tv: { root: null, profile: null }, movies: { root: 2, profile: 12 } });
  assert.deepEqual(saved, before);
  assert.deepEqual(next.library.tv, saved.library.tv);
  assert.deepEqual(next.library.movies, { ...view, root_folder_id: 2, quality_profile_id: 12 });
  assert.equal(next.library.default_domain, 'movies');
  assert.equal(next.certification_country, 'is');
  // Skipping without a choice must not move anyone's starting library.
  const none = { root: null, profile: null };
  assert.deepEqual(withDefaults(saved, { tv: none, movies: none }), saved);
  // Completing the wizard without TV forgets its old defaults, and nothing else.
  const movies = { root: 2, profile: 12 };
  const { root_folder_id: _, ...cleared } = saved.library.tv;
  assert.deepEqual(withDefaults(saved, { tv: none, movies }, true).library.tv, cleared);
  assert.deepEqual(withDefaults(saved, { tv: none, movies }, true).library.movies, { ...view, root_folder_id: 2, quality_profile_id: 12 });
});

test('folder names are safe path components', () => {
  assert.equal(folderName('The Matrix', 1999), 'The Matrix (1999)');
  assert.equal(folderName('ONE PIECE (2023)', 2023), 'ONE PIECE (2023)');
  assert.equal(folderName('Mission: Impossible', 1996), 'Mission - Impossible (1996)');
  assert.equal(folderName('../../etc/passwd', null), 'etc - passwd');
  assert.equal(folderName('Face/Off', 1997), 'Face - Off (1997)');
  assert.equal(folderName('What?', null), 'What');
  assert.equal(folderName('...', 2000), '');
});

test('test results name the version and warn about lost history', () => {
  assert.equal(testSummary({ application_version: 'v4.6.0', domains: [] }), 'Connected to version 4.6.0.');
  assert.equal(testSummary({ capabilities: {}, domains: [] }), 'Connection works.');
  assert.match(testSummary({ sabnzbd_version: '4.3', domains: [], warnings: ['removes_completed_downloads'] }), /4\.3\..*imports can be missed/);
  assert.match(testSummary({ nzbget_version: '24.3', domains: [], warnings: ['testing_version', 'short_history_retention'] }), /24\.3\..*KeepHistory/);
});

test('failures say what to try and never show a bare code alone', () => {
  assert.match(connectionProblem({ error: 'Provider connection failed', code: 'transport_error' }, 'NZBGet', 'http://h:1'), /NZBGet at http:\/\/h:1.*running/);
  assert.equal(connectionProblem({ error: 'Category missing', code: 'sabnzbd_category_missing' }, 'SABnzbd', 'http://h'), 'Category missing.');
  assert.match(folderProblem({ code: 'root_unavailable_or_not_writable', error: 'Any text.' }), /already exist/);
  assert.match(folderProblem({ code: 'root_exists', error: 'root_exists' }), /could not be added/);
  assert.equal(folderProblem({ error: 'Offline.' }), 'Offline.');
});
