const reasonText:Record<string,string>={
    wrong_media_category:'The indexer category does not match this target',
    wrong_media_identifiers:'The release identifies a different title',
    quality_not_allowed:'The profile excludes this quality',
    quality_profile_unconfigured:'Choose a quality profile for this title',
    size_outside_profile:'The size is outside the profile limits',
    cutoff_met:'The existing file meets the cutoff',
    custom_format_minimum_score:'The custom format score is too low',
    language_not_wanted:'The profile excludes this language',
    original_language_unknown:'The original language of this movie is not known yet. Refresh its metadata and search again',
    not_quality_upgrade:'This release would not improve quality',
    upgrades_disabled:'Upgrades are disabled for this profile',
    title_removed:'The title is no longer in the library',
    tag_mismatch:'The indexer tags do not match this title',
    release_required_term_missing:'A required release term is missing',
    release_policy_unconfigured:'No background delay policy was saved for this media type',
    target_conflict:'Another download already covers this target. It is released when that download is imported or fails',
    failed_download_limit:'Too many downloads for this title failed within a day. RSS tries again later; you can still search and grab',
    not_revision_upgrade:'The existing file is a newer version of the same quality',
    custom_format_not_upgrade:'The custom format score would not improve',
    not_custom_format_upgrade:'The custom format score is lower than that of the existing file',
    filename_target_mismatch:'The file name belongs to a different title or episode',
    filename_year_mismatch:'The year in the file name does not match',
    unsupported_file_type:'This file type is not supported',
    sample_file:'The file is a sample',
    quality_unknown:'The quality cannot be read from the name',
    ambiguous_files:'More than one file fits, so none was chosen',
    path_mapping_missing:'The folder that the client reports cannot be found here',
    presence_unconfirmed:'The client has this download, but hrrdarr cannot show that it was the one to add it',
    preexisting_download:'The client already had this download',
    hash_conflict:'The client still has this download from an earlier grab. Remove it there first',
    not_observed:'The client does not list this download',
    submission_unknown:'The client did not confirm the download',
    released_by_user:'You gave up on this download',
    download_client_unavailable:'No eligible download client is available',
};

/** Reasons of a blocked import, without the codes that only say that there is a reason. */
export function importReasons(codes: readonly string[]): string[] {
  const told = codes.filter(code => code !== 'quality_rejected' && !code.startsWith('hc021_'));
  return (told.length ? told : codes).map(releaseReason);
}

/** What **Import anyway** overrides. Mirrors `Waiver::covers` on the server, which decides. */
const WAIVABLE: ReadonlySet<string> = new Set([
  'quality_not_allowed', 'language_not_wanted', 'custom_format_minimum_score', 'quality_profile_unconfigured',
  'quality_policy_unconfigured', 'existing_quality_unknown', 'cutoff_met', 'not_quality_upgrade',
  'upgrades_disabled', 'not_revision_upgrade', 'revision_unknown', 'revision_upgrade_disabled',
  'revision_age_unknown', 'revision_too_old', 'existing_revision_unknown', 'repack_upgrade_disabled',
  'repack_group_mismatch', 'anime_revision_group_mismatch', 'custom_format_not_upgrade', 'not_custom_format_upgrade',
  'not_custom_format_upgrade_after_rename', 'custom_format_upgrade_increment', 'size_outside_profile', 'size_or_runtime_unknown',
]);

/** Whether only the profile, and not the file itself, stands in the way of an import. */
export function refusedByProfile(codes: readonly string[]): boolean {
  const told = codes.filter(code => code !== 'quality_rejected' && !code.startsWith('hc021_'));
  return codes.includes('quality_rejected') && told.length > 0 && told.every(code => WAIVABLE.has(code));
}

export function releaseReason(code: string): string {
  return Object.hasOwn(reasonText, code) ? reasonText[code] : code.replaceAll('_', ' ');
}

/** Why a command ended or waits, for codes that name a fault of the work and not of a release. */
const commandText: Record<string, string> = {
  interrupted: 'hrrdarr stopped while this was running',
  storage_error: 'The database could not be read or written',
  provider_changed: 'The connection was changed or turned off',
  provider_unavailable: 'The service could not be reached',
  refresh_timeout: 'The service took too long to answer',
  refresh_failed: 'The service answered with an error',
  refresh_limit: 'The answer was larger than allowed',
  no_eligible_release: 'This search found no release that the profile accepts yet',
  target_changed: 'The title was changed or removed',
  search_limit: 'The indexer sent more results than one search can read',
  candidate_limit: 'Too many releases are already waiting',
  metadata_not_found: 'The catalogue does not have this title',
  metadata_unavailable: 'The catalogue could not be reached',
  metadata_rate_limited: 'The catalogue asked to wait',
};

export const eventReason = (code: string): string =>
  Object.hasOwn(commandText, code) ? commandText[code]! : releaseReason(code);
