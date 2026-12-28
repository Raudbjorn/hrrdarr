import test from 'node:test';
import assert from 'node:assert/strict';
import { choicePatch, defaultChoices, monitoringOptions } from '../src/lib/import-choices.ts';

const choices = change => ({ ...defaultChoices(), profile: 4, ...change });

test('each library is sent only its own settings', () => {
  assert.deepEqual(choicePatch('tv', choices({})), { monitored: true, quality_profile_id: 4, series_type: 'standard', season_folder: true });
  assert.deepEqual(choicePatch('movies', choices({ availability: 'announced', tags: [2, 3] })),
    { monitored: true, quality_profile_id: 4, tags: { mode: 'replace', ids: [2, 3] }, minimum_availability: 'announced' });
});

test('monitoring off is not an episode preset, and an explicit empty profile is left out', () => {
  assert.deepEqual(choicePatch('tv', choices({ profile: null, monitoring: 'off', seriesType: 'daily', seasonFolder: false })),
    { monitored: false, series_type: 'daily', season_folder: false });
  assert.equal(choicePatch('tv', choices({ monitoring: 'pilot' })).episode_monitor, 'pilot');
});

test('presets that depend on files are not offered before the files are known', () => {
  const offered = monitoringOptions('tv').map(option => option.value);
  assert.ok(!offered.includes('missing') && !offered.includes('existing'));
  assert.deepEqual(monitoringOptions('movies').map(option => option.value), ['all', 'off']);
});
