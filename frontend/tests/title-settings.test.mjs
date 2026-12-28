import assert from 'node:assert/strict';
import test from 'node:test';
import {changedSettings} from '../src/lib/title-settings.ts';

const loaded = {quality_profile_id: 1, series_type: 'standard', season_folder: true, use_scene_numbering: false, monitor_new_items: 'all'};

test('a title form sends only what the user changed, so a concurrent change survives', () => {
  assert.deepEqual(changedSettings(loaded, {...loaded, season_folder: null}), {season_folder: null});
  assert.deepEqual(changedSettings(loaded, {...loaded, quality_profile_id: null, monitor_new_items: 'none'}), {quality_profile_id: null, monitor_new_items: 'none'});
  assert.deepEqual(changedSettings({quality_profile_id: null, minimum_availability: null}, {quality_profile_id: 3, minimum_availability: null}), {quality_profile_id: 3});
  assert.deepEqual(changedSettings(loaded, {...loaded}), {});
});
