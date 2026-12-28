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
