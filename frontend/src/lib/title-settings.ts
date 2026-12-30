import type { LibraryPatch } from './api.generated';

/** The settings one title's form edits. */
export type TitleSettings = Pick<LibraryPatch, 'quality_profile_id' | 'episode_order' | 'series_type' | 'season_folder' | 'use_scene_numbering' | 'monitor_new_items' | 'minimum_availability'>;

/**
 * Only the settings the user changed since the form loaded. The rest may have changed elsewhere
 * meanwhile, and sending this form's old copy would silently revert that.
 */
export function changedSettings(loaded: TitleSettings, draft: TitleSettings): LibraryPatch {
  return Object.fromEntries(Object.entries(draft).filter(([key, value]) => value !== loaded[key as keyof TitleSettings]));
}
