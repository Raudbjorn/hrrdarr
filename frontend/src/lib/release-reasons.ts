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
    download_client_unavailable:'No eligible download client is available',
};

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
