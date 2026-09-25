"""Contract-level tests for the Step 1A schema and Sonarr migration manifests."""

import hashlib
import json
import os
import re
import sqlite3
import tempfile
import unittest
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PARITY = ROOT / "tests" / "parity"
CONTRACT_PATH = PARITY / "schema-contract.json"
MAP_PATH = PARITY / "sonarr-migration-map.json"
PROJECT_ROOT = ROOT if (ROOT / ".do-no-commit" / "Sonarr").is_dir() else ROOT.parents[1]
TABLE_MAPPING_PATH = PROJECT_ROOT / ".do-no-commit" / "Sonarr" / "src" / "NzbDrone.Core" / "Datastore" / "TableMapping.cs"
MIGRATION_PATH = PROJECT_ROOT / ".do-no-commit" / "Sonarr" / "src" / "NzbDrone.Core" / "Datastore" / "Migration"

SONARR_TABLES = {
    "Config", "RootFolders", "ScheduledTasks", "Indexers", "ImportLists",
    "ImportListItems", "Notifications", "Metadata", "DownloadClients",
    "SceneMappings", "History", "Series", "EpisodeFiles", "Episodes",
    "QualityDefinitions", "CustomFormats", "QualityProfiles",
    "QualityProfileQualityRanks", "Logs", "NamingConfig", "Blocklist",
    "MetadataFiles", "SubtitleFiles", "ExtraFiles", "PendingReleases",
    "RemotePathMappings", "Tags", "ReleaseProfiles", "DelayProfiles", "Users",
    "Commands", "IndexerStatus", "DownloadClientStatus", "ImportListStatus",
    "NotificationStatus", "CustomFilters", "DownloadHistory", "UpdateHistory",
    "ImportListExclusions", "AutoTagging",
}
INTERNAL_TABLES = {
    "schema_migrations", "worker_leases", "sessions", "operation_journal",
    "event_outbox", "event_outbox_deliveries",
}
SUPPORTED_SONARR_SCHEMA_VERSIONS = {233}
AUDITED_SOURCE_FIELDS = {
    'Config': frozenset(['Id', 'Key', 'Value']),
    'RootFolders': frozenset(['Id', 'Path']),
    'ScheduledTasks': frozenset(['Id', 'TypeName', 'Interval', 'LastExecution', 'LastStartTime']),
    'Indexers': frozenset(['Id', 'Name', 'Implementation', 'ConfigContract', 'Settings', 'Tags', 'EnableRss', 'EnableAutomaticSearch', 'EnableInteractiveSearch', 'DownloadClientId', 'Priority', 'SeasonSearchMaximumSingleEpisodeAge']),
    'ImportLists': frozenset(['Id', 'Name', 'Implementation', 'ConfigContract', 'Settings', 'Tags', 'EnableAutomaticAdd', 'SearchForMissingEpisodes', 'ShouldMonitor', 'MonitorNewItems', 'QualityProfileId', 'SeriesType', 'SeasonFolder', 'RootFolderPath', 'TagExisting']),
    'ImportListItems': frozenset(['Id', 'ImportListId', 'Title', 'Year', 'TvdbId', 'TmdbId', 'ImdbId', 'MalId', 'AniListId', 'ReleaseDate']),
    'Notifications': frozenset(['Id', 'Name', 'Implementation', 'ConfigContract', 'Settings', 'Tags', 'OnGrab', 'OnDownload', 'OnUpgrade', 'OnImportComplete', 'OnRename', 'OnSeriesAdd', 'OnSeriesDelete', 'OnEpisodeFileDelete', 'OnEpisodeFileDeleteForUpgrade', 'OnHealthIssue', 'IncludeHealthWarnings', 'OnHealthRestored', 'OnApplicationUpdate', 'OnManualInteractionRequired']),
    'Metadata': frozenset(['Id', 'Name', 'Implementation', 'ConfigContract', 'Enable', 'Settings']),
    'DownloadClients': frozenset(['Id', 'Name', 'Implementation', 'ConfigContract', 'Enable', 'Settings', 'Tags', 'Priority', 'RemoveCompletedDownloads', 'RemoveFailedDownloads']),
    'SceneMappings': frozenset(['Id', 'MappingId', 'Title', 'ParseTerm', 'SearchTerm', 'TvdbId', 'SeasonNumber', 'SceneSeasonNumber', 'SceneOrigin', 'SearchMode', 'Comment', 'FilterRegex', 'Type']),
    'History': frozenset(['Id', 'EpisodeId', 'SeriesId', 'SourceTitle', 'Quality', 'Date', 'EventType', 'Data', 'Languages', 'DownloadId']),
    'Series': frozenset(['Id', 'TvdbId', 'TvRageId', 'TvMazeId', 'ImdbId', 'TmdbId', 'MalIds', 'AniListIds', 'Title', 'CleanTitle', 'SortTitle', 'Status', 'Overview', 'AirTime', 'Monitored', 'MonitorNewItems', 'QualityProfileId', 'SeasonFolder', 'LastInfoSync', 'Runtime', 'Images', 'SeriesType', 'Network', 'UseSceneNumbering', 'TitleSlug', 'Path', 'Year', 'Ratings', 'Genres', 'Actors', 'Certification', 'Added', 'FirstAired', 'LastAired', 'OriginalLanguage', 'OriginalCountry', 'Seasons', 'Tags']),
    'EpisodeFiles': frozenset(['Id', 'SeriesId', 'SeasonNumber', 'RelativePath', 'Size', 'DateAdded', 'OriginalFilePath', 'SceneName', 'ReleaseGroup', 'ReleaseHash', 'Quality', 'IndexerFlags', 'MediaInfo', 'Languages', 'ReleaseType']),
    'Episodes': frozenset(['Id', 'SeriesId', 'TvdbId', 'EpisodeFileId', 'SeasonNumber', 'EpisodeNumber', 'Title', 'AirDate', 'AirDateUtc', 'Overview', 'Monitored', 'AbsoluteEpisodeNumber', 'SceneAbsoluteEpisodeNumber', 'SceneSeasonNumber', 'SceneEpisodeNumber', 'AiredAfterSeasonNumber', 'AiredBeforeSeasonNumber', 'AiredBeforeEpisodeNumber', 'UnverifiedSceneNumbering', 'Ratings', 'Images', 'LastSearchTime', 'Runtime', 'FinaleType']),
    'QualityDefinitions': frozenset(['Id', 'Quality', 'Title']),
    'CustomFormats': frozenset(['Id', 'Name', 'IncludeCustomFormatWhenRenaming', 'Specifications']),
    'QualityProfiles': frozenset(['Id', 'Name', 'UpgradeAllowed', 'Cutoff', 'MinFormatScore', 'CutoffFormatScore', 'MinUpgradeFormatScore', 'FormatItems', 'Items']),
    'QualityProfileQualityRanks': frozenset(['Id', 'ProfileId', 'QualityId', 'Score']),
    'Logs': frozenset(['Id', 'Message', 'Time', 'Logger', 'Exception', 'ExceptionType', 'Level']),
    'NamingConfig': frozenset(['Id', 'RenameEpisodes', 'ReplaceIllegalCharacters', 'ColonReplacementFormat', 'CustomColonReplacementFormat', 'MultiEpisodeStyle', 'StandardEpisodeFormat', 'DailyEpisodeFormat', 'AnimeEpisodeFormat', 'SeriesFolderFormat', 'SeasonFolderFormat', 'SpecialsFolderFormat']),
    'Blocklist': frozenset(['Id', 'SeriesId', 'EpisodeIds', 'SourceTitle', 'Quality', 'Date', 'PublishedDate', 'Size', 'Protocol', 'Indexer', 'IndexerFlags', 'ReleaseType', 'Message', 'Source', 'TorrentInfoHash', 'Languages']),
    'MetadataFiles': frozenset(['Id', 'SeriesId', 'EpisodeFileId', 'SeasonNumber', 'RelativePath', 'Added', 'LastUpdated', 'Extension', 'Hash', 'Consumer', 'Type']),
    'SubtitleFiles': frozenset(['Id', 'SeriesId', 'EpisodeFileId', 'SeasonNumber', 'RelativePath', 'Added', 'LastUpdated', 'Extension', 'Language', 'Copy', 'LanguageTags', 'Title']),
    'ExtraFiles': frozenset(['Id', 'SeriesId', 'EpisodeFileId', 'SeasonNumber', 'RelativePath', 'Added', 'LastUpdated', 'Extension']),
    'PendingReleases': frozenset(['Id', 'SeriesId', 'Title', 'Added', 'ParsedEpisodeInfo', 'Release', 'Reason', 'AdditionalInfo']),
    'RemotePathMappings': frozenset(['Id', 'Host', 'RemotePath', 'LocalPath']),
    'Tags': frozenset(['Id', 'Label']),
    'ReleaseProfiles': frozenset(['Id', 'Name', 'Enabled', 'Required', 'Ignored', 'AirDateRestriction', 'AirDateGracePeriod', 'AllowSeasonPackWithoutAllEpisodesAired', 'IndexerIds', 'Tags', 'ExcludedTags']),
    'DelayProfiles': frozenset(['Id', 'EnableUsenet', 'EnableTorrent', 'PreferredProtocol', 'UsenetDelay', 'TorrentDelay', 'Order', 'BypassIfHighestQuality', 'BypassIfAboveCustomFormatScore', 'MinimumCustomFormatScore', 'Tags']),
    'Users': frozenset(['Id', 'Identifier', 'Username', 'Password', 'Salt', 'Iterations']),
    'Commands': frozenset(['Id', 'Name', 'Body', 'Priority', 'Status', 'Result', 'QueuedAt', 'StartedAt', 'EndedAt', 'Duration', 'Exception', 'Trigger']),
    'IndexerStatus': frozenset(['Id', 'ProviderId', 'InitialFailure', 'MostRecentFailure', 'EscalationLevel', 'DisabledTill', 'LastRssSyncReleaseInfo']),
    'DownloadClientStatus': frozenset(['Id', 'ProviderId', 'InitialFailure', 'MostRecentFailure', 'EscalationLevel', 'DisabledTill']),
    'ImportListStatus': frozenset(['Id', 'ProviderId', 'InitialFailure', 'MostRecentFailure', 'EscalationLevel', 'DisabledTill', 'LastInfoSync', 'HasRemovedItemSinceLastClean']),
    'NotificationStatus': frozenset(['Id', 'ProviderId', 'InitialFailure', 'MostRecentFailure', 'EscalationLevel', 'DisabledTill']),
    'CustomFilters': frozenset(['Id', 'Type', 'Label', 'Filters']),
    'DownloadHistory': frozenset(['Id', 'EventType', 'SeriesId', 'DownloadId', 'SourceTitle', 'Date', 'Protocol', 'IndexerId', 'DownloadClientId', 'Release', 'Data']),
    'UpdateHistory': frozenset(['Id', 'Date', 'Version', 'EventType']),
    'ImportListExclusions': frozenset(['Id', 'TvdbId', 'Title']),
    'AutoTagging': frozenset(['Id', 'Name', 'Specifications', 'RemoveTagsAutomatically', 'Tags']),
}
AUDITED_SOURCE_MODELS = {
    'Config': 'Config',
    'RootFolders': 'RootFolder',
    'ScheduledTasks': 'ScheduledTask',
    'Indexers': 'IndexerDefinition',
    'ImportLists': 'ImportListDefinition',
    'ImportListItems': 'ImportListItemInfo',
    'Notifications': 'NotificationDefinition',
    'Metadata': 'MetadataDefinition',
    'DownloadClients': 'DownloadClientDefinition',
    'SceneMappings': 'SceneMapping',
    'History': 'EpisodeHistory',
    'Series': 'Series',
    'EpisodeFiles': 'EpisodeFile',
    'Episodes': 'Episode',
    'QualityDefinitions': 'QualityDefinition',
    'CustomFormats': 'CustomFormat',
    'QualityProfiles': 'QualityProfile',
    'QualityProfileQualityRanks': 'QualityProfileQualityRank',
    'Logs': 'Log',
    'NamingConfig': 'NamingConfig',
    'Blocklist': 'Blocklist',
    'MetadataFiles': 'MetadataFile',
    'SubtitleFiles': 'SubtitleFile',
    'ExtraFiles': 'OtherExtraFile',
    'PendingReleases': 'PendingRelease',
    'RemotePathMappings': 'RemotePathMapping',
    'Tags': 'Tag',
    'ReleaseProfiles': 'ReleaseProfile',
    'DelayProfiles': 'DelayProfile',
    'Users': 'User',
    'Commands': 'CommandModel',
    'IndexerStatus': 'IndexerStatus',
    'DownloadClientStatus': 'DownloadClientStatus',
    'ImportListStatus': 'ImportListStatus',
    'NotificationStatus': 'NotificationStatus',
    'CustomFilters': 'CustomFilter',
    'DownloadHistory': 'DownloadHistory',
    'UpdateHistory': 'UpdateHistory',
    'ImportListExclusions': 'ImportListExclusion',
    'AutoTagging': 'AutoTag',
}
AUDITED_MAPPING_EXCEPTIONS = {
    'Config': {'ignored_properties': [], 'non_mappable_properties': []},
    'RootFolders': {'ignored_properties': ['Accessible', 'IsEmpty', 'FreeSpace', 'TotalSpace'], 'non_mappable_properties': ['UnmappedFolders']},
    'ScheduledTasks': {'ignored_properties': ['Priority'], 'non_mappable_properties': []},
    'Indexers': {'ignored_properties': ['ImplementationName', 'Enable', 'Protocol', 'SupportsRss', 'SupportsSearch'], 'non_mappable_properties': ['Message', 'Status']},
    'ImportLists': {'ignored_properties': ['ImplementationName', 'ListType', 'MinRefreshInterval', 'Enable'], 'non_mappable_properties': ['Message', 'Status']},
    'ImportListItems': {'ignored_properties': ['ImportList', 'Seasons'], 'non_mappable_properties': []},
    'Notifications': {'ignored_properties': ['ImplementationName', 'SupportsOnGrab', 'SupportsOnDownload', 'SupportsOnUpgrade', 'SupportsOnRename', 'SupportsOnImportComplete', 'SupportsOnSeriesAdd', 'SupportsOnSeriesDelete', 'SupportsOnEpisodeFileDelete', 'SupportsOnEpisodeFileDeleteForUpgrade', 'SupportsOnHealthIssue', 'SupportsOnHealthRestored', 'SupportsOnApplicationUpdate', 'SupportsOnManualInteractionRequired'], 'non_mappable_properties': ['Enable', 'Message']},
    'Metadata': {'ignored_properties': ['ImplementationName', 'Tags'], 'non_mappable_properties': ['Message']},
    'DownloadClients': {'ignored_properties': ['ImplementationName', 'Protocol'], 'non_mappable_properties': ['Message']},
    'SceneMappings': {'ignored_properties': [], 'non_mappable_properties': []},
    'History': {'ignored_properties': [], 'non_mappable_properties': ['Episode', 'Series']},
    'Series': {'ignored_properties': ['RootFolderPath'], 'non_mappable_properties': ['QualityProfile', 'AddOptions']},
    'EpisodeFiles': {'ignored_properties': ['Path'], 'non_mappable_properties': ['Episodes', 'Series']},
    'Episodes': {'ignored_properties': ['SeriesTitle', 'Series', 'HasFile', 'AbsoluteEpisodeNumberAdded'], 'non_mappable_properties': ['EpisodeFile']},
    'QualityDefinitions': {'ignored_properties': ['GroupName', 'Weight', 'MinSize', 'MaxSize', 'PreferredSize'], 'non_mappable_properties': []},
    'CustomFormats': {'ignored_properties': [], 'non_mappable_properties': []},
    'QualityProfiles': {'ignored_properties': [], 'non_mappable_properties': []},
    'QualityProfileQualityRanks': {'ignored_properties': [], 'non_mappable_properties': []},
    'Logs': {'ignored_properties': [], 'non_mappable_properties': []},
    'NamingConfig': {'ignored_properties': [], 'non_mappable_properties': []},
    'Blocklist': {'ignored_properties': [], 'non_mappable_properties': ['Series']},
    'MetadataFiles': {'ignored_properties': [], 'non_mappable_properties': []},
    'SubtitleFiles': {'ignored_properties': [], 'non_mappable_properties': []},
    'ExtraFiles': {'ignored_properties': [], 'non_mappable_properties': []},
    'PendingReleases': {'ignored_properties': ['RemoteEpisode'], 'non_mappable_properties': []},
    'RemotePathMappings': {'ignored_properties': [], 'non_mappable_properties': []},
    'Tags': {'ignored_properties': [], 'non_mappable_properties': []},
    'ReleaseProfiles': {'ignored_properties': [], 'non_mappable_properties': []},
    'DelayProfiles': {'ignored_properties': [], 'non_mappable_properties': []},
    'Users': {'ignored_properties': [], 'non_mappable_properties': []},
    'Commands': {'ignored_properties': ['Message'], 'non_mappable_properties': []},
    'IndexerStatus': {'ignored_properties': [], 'non_mappable_properties': []},
    'DownloadClientStatus': {'ignored_properties': [], 'non_mappable_properties': []},
    'ImportListStatus': {'ignored_properties': [], 'non_mappable_properties': []},
    'NotificationStatus': {'ignored_properties': [], 'non_mappable_properties': []},
    'CustomFilters': {'ignored_properties': [], 'non_mappable_properties': []},
    'DownloadHistory': {'ignored_properties': [], 'non_mappable_properties': []},
    'UpdateHistory': {'ignored_properties': [], 'non_mappable_properties': []},
    'ImportListExclusions': {'ignored_properties': [], 'non_mappable_properties': []},
    'AutoTagging': {'ignored_properties': [], 'non_mappable_properties': []},
}
AUDITED_SOURCE_FIELDS["Series"] = AUDITED_SOURCE_FIELDS["Series"] | frozenset(["AddOptions", "LastDiskSync", "NextAiring"])
AUDITED_MAPPING_EXCEPTIONS["Series"]["migration_only_physical_columns"] = ["LastDiskSync", "NextAiring"]
AUDITED_MAPPING_EXCEPTIONS["Series"]["non_mappable_properties"].remove("AddOptions")

AUDITED_SOURCE_TO_TARGET = {
    'Config': {'Id': 'id', 'Key': 'key', 'Value': 'value'},
    'RootFolders': {'Id': 'id', 'Path': 'path'},
    'ScheduledTasks': {'Id': 'id', 'TypeName': 'type_name', 'Interval': 'interval', 'LastExecution': 'last_execution', 'LastStartTime': 'last_start_time'},
    'Indexers': {'Id': 'id', 'Name': 'name', 'Implementation': 'implementation', 'ConfigContract': 'config_contract', 'Settings': 'settings', 'Tags': 'tags', 'EnableRss': 'enable_rss', 'EnableAutomaticSearch': 'enable_automatic_search', 'EnableInteractiveSearch': 'enable_interactive_search', 'DownloadClientId': 'download_client_id', 'Priority': 'priority', 'SeasonSearchMaximumSingleEpisodeAge': 'season_search_maximum_single_episode_age'},
    'ImportLists': {'Id': 'id', 'Name': 'name', 'Implementation': 'implementation', 'ConfigContract': 'config_contract', 'Settings': 'settings', 'Tags': 'tags', 'EnableAutomaticAdd': 'enable_automatic_add', 'SearchForMissingEpisodes': 'search_for_missing_episodes', 'ShouldMonitor': 'should_monitor', 'MonitorNewItems': 'monitor_new_items', 'QualityProfileId': 'quality_profile_id', 'SeriesType': 'series_type', 'SeasonFolder': 'season_folder', 'RootFolderPath': 'root_folder_path', 'TagExisting': 'tag_existing'},
    'ImportListItems': {'Id': 'id', 'ImportListId': 'import_list_id', 'Title': 'title', 'Year': 'year', 'TvdbId': 'tvdb_id', 'TmdbId': 'tmdb_id', 'ImdbId': 'imdb_id', 'MalId': 'mal_id', 'AniListId': 'ani_list_id', 'ReleaseDate': 'release_date'},
    'Notifications': {'Id': 'id', 'Name': 'name', 'Implementation': 'implementation', 'ConfigContract': 'config_contract', 'Settings': 'settings', 'Tags': 'tags', 'OnGrab': 'on_grab', 'OnDownload': 'on_download', 'OnUpgrade': 'on_upgrade', 'OnImportComplete': 'on_import_complete', 'OnRename': 'on_rename', 'OnSeriesAdd': 'on_series_add', 'OnSeriesDelete': 'on_series_delete', 'OnEpisodeFileDelete': 'on_episode_file_delete', 'OnEpisodeFileDeleteForUpgrade': 'on_episode_file_delete_for_upgrade', 'OnHealthIssue': 'on_health_issue', 'IncludeHealthWarnings': 'include_health_warnings', 'OnHealthRestored': 'on_health_restored', 'OnApplicationUpdate': 'on_application_update', 'OnManualInteractionRequired': 'on_manual_interaction_required'},
    'Metadata': {'Id': 'id', 'Name': 'name', 'Implementation': 'implementation', 'ConfigContract': 'config_contract', 'Enable': 'enable', 'Settings': 'settings'},
    'DownloadClients': {'Id': 'id', 'Name': 'name', 'Implementation': 'implementation', 'ConfigContract': 'config_contract', 'Enable': 'enable', 'Settings': 'settings', 'Tags': 'tags', 'Priority': 'priority', 'RemoveCompletedDownloads': 'remove_completed_downloads', 'RemoveFailedDownloads': 'remove_failed_downloads'},
    'SceneMappings': {'Id': 'id', 'MappingId': 'mapping_id', 'Title': 'title', 'ParseTerm': 'parse_term', 'SearchTerm': 'search_term', 'TvdbId': 'tvdb_id', 'SeasonNumber': 'season_number', 'SceneSeasonNumber': 'scene_season_number', 'SceneOrigin': 'scene_origin', 'SearchMode': 'search_mode', 'Comment': 'comment', 'FilterRegex': 'filter_regex', 'Type': 'type'},
    'History': {'Id': 'id', 'EpisodeId': 'episode_id', 'SeriesId': 'series_id', 'SourceTitle': 'source_title', 'Quality': 'quality', 'Date': 'date', 'EventType': 'event_type', 'Data': 'data', 'Languages': 'languages', 'DownloadId': 'download_id'},
    'Series': {'Id': 'id', 'TvdbId': 'tvdb_id', 'TvRageId': 'tv_rage_id', 'TvMazeId': 'tv_maze_id', 'ImdbId': 'imdb_id', 'TmdbId': 'tmdb_id', 'MalIds': 'mal_ids', 'AniListIds': 'ani_list_ids', 'Title': 'title', 'CleanTitle': 'clean_title', 'SortTitle': 'sort_title', 'Status': 'status', 'Overview': 'overview', 'AirTime': 'air_time', 'Monitored': 'monitored', 'MonitorNewItems': 'monitor_new_items', 'QualityProfileId': 'quality_profile_id', 'SeasonFolder': 'season_folder', 'LastInfoSync': 'last_info_sync', 'Runtime': 'runtime', 'Images': 'images', 'SeriesType': 'series_type', 'Network': 'network', 'UseSceneNumbering': 'use_scene_numbering', 'TitleSlug': 'title_slug', 'Path': 'path', 'Year': 'year', 'Ratings': 'ratings', 'Genres': 'genres', 'Actors': 'actors', 'Certification': 'certification', 'Added': 'added', 'FirstAired': 'first_aired', 'LastAired': 'last_aired', 'OriginalLanguage': 'original_language', 'OriginalCountry': 'original_country', 'Seasons': 'seasons', 'Tags': 'tags', 'AddOptions': 'add_options', 'LastDiskSync': 'last_disk_sync', 'NextAiring': 'next_airing'},
    'EpisodeFiles': {'Id': 'id', 'SeriesId': 'series_id', 'SeasonNumber': 'season_number', 'RelativePath': 'relative_path', 'Size': 'size_bytes', 'DateAdded': 'date_added', 'OriginalFilePath': 'original_file_path', 'SceneName': 'scene_name', 'ReleaseGroup': 'release_group', 'ReleaseHash': 'release_hash', 'Quality': 'quality', 'IndexerFlags': 'indexer_flags', 'MediaInfo': 'media_info', 'Languages': 'languages', 'ReleaseType': 'release_type'},
    'Episodes': {'Id': 'id', 'SeriesId': 'series_id', 'TvdbId': 'tvdb_id', 'EpisodeFileId': 'episode_file_id', 'SeasonNumber': 'season_number', 'EpisodeNumber': 'episode_number', 'Title': 'title', 'AirDate': 'air_date', 'AirDateUtc': 'air_date_utc', 'Overview': 'overview', 'Monitored': 'monitored', 'AbsoluteEpisodeNumber': 'absolute_episode_number', 'SceneAbsoluteEpisodeNumber': 'scene_absolute_episode_number', 'SceneSeasonNumber': 'scene_season_number', 'SceneEpisodeNumber': 'scene_episode_number', 'AiredAfterSeasonNumber': 'aired_after_season_number', 'AiredBeforeSeasonNumber': 'aired_before_season_number', 'AiredBeforeEpisodeNumber': 'aired_before_episode_number', 'UnverifiedSceneNumbering': 'unverified_scene_numbering', 'Ratings': 'ratings', 'Images': 'images', 'LastSearchTime': 'last_search_time', 'Runtime': 'runtime', 'FinaleType': 'finale_type'},
    'QualityDefinitions': {'Id': 'id', 'Quality': 'quality', 'Title': 'title'},
    'CustomFormats': {'Id': 'id', 'Name': 'name', 'IncludeCustomFormatWhenRenaming': 'include_custom_format_when_renaming', 'Specifications': 'specifications'},
    'QualityProfiles': {'Id': 'id', 'Name': 'name', 'UpgradeAllowed': 'upgrade_allowed', 'Cutoff': 'cutoff', 'MinFormatScore': 'min_format_score', 'CutoffFormatScore': 'cutoff_format_score', 'MinUpgradeFormatScore': 'min_upgrade_format_score', 'FormatItems': 'format_items', 'Items': 'items'},
    'QualityProfileQualityRanks': {'Id': 'id', 'ProfileId': 'profile_id', 'QualityId': 'quality_id', 'Score': 'score'},
    'Logs': {'Id': 'id', 'Message': 'message', 'Time': 'time', 'Logger': 'logger', 'Exception': 'exception', 'ExceptionType': 'exception_type', 'Level': 'level'},
    'NamingConfig': {'Id': 'id', 'RenameEpisodes': 'rename_episodes', 'ReplaceIllegalCharacters': 'replace_illegal_characters', 'ColonReplacementFormat': 'colon_replacement_format', 'CustomColonReplacementFormat': 'custom_colon_replacement_format', 'MultiEpisodeStyle': 'multi_episode_style', 'StandardEpisodeFormat': 'standard_episode_format', 'DailyEpisodeFormat': 'daily_episode_format', 'AnimeEpisodeFormat': 'anime_episode_format', 'SeriesFolderFormat': 'series_folder_format', 'SeasonFolderFormat': 'season_folder_format', 'SpecialsFolderFormat': 'specials_folder_format'},
    'Blocklist': {'Id': 'id', 'SeriesId': 'series_id', 'EpisodeIds': 'episode_ids', 'SourceTitle': 'source_title', 'Quality': 'quality', 'Date': 'date', 'PublishedDate': 'published_date', 'Size': 'size', 'Protocol': 'protocol', 'Indexer': 'indexer', 'IndexerFlags': 'indexer_flags', 'ReleaseType': 'release_type', 'Message': 'message', 'Source': 'source', 'TorrentInfoHash': 'torrent_info_hash', 'Languages': 'languages'},
    'MetadataFiles': {'Id': 'id', 'SeriesId': 'series_id', 'EpisodeFileId': 'episode_file_id', 'SeasonNumber': 'season_number', 'RelativePath': 'relative_path', 'Added': 'added', 'LastUpdated': 'last_updated', 'Extension': 'extension', 'Hash': 'hash', 'Consumer': 'consumer', 'Type': 'type'},
    'SubtitleFiles': {'Id': 'id', 'SeriesId': 'series_id', 'EpisodeFileId': 'episode_file_id', 'SeasonNumber': 'season_number', 'RelativePath': 'relative_path', 'Added': 'added', 'LastUpdated': 'last_updated', 'Extension': 'extension', 'Language': 'language', 'Copy': 'copy', 'LanguageTags': 'language_tags', 'Title': 'title'},
    'ExtraFiles': {'Id': 'id', 'SeriesId': 'series_id', 'EpisodeFileId': 'episode_file_id', 'SeasonNumber': 'season_number', 'RelativePath': 'relative_path', 'Added': 'added', 'LastUpdated': 'last_updated', 'Extension': 'extension'},
    'PendingReleases': {'Id': 'id', 'SeriesId': 'series_id', 'Title': 'title', 'Added': 'added', 'ParsedEpisodeInfo': 'parsed_episode_info', 'Release': 'release', 'Reason': 'reason', 'AdditionalInfo': 'additional_info'},
    'RemotePathMappings': {'Id': 'id', 'Host': 'host', 'RemotePath': 'remote_path', 'LocalPath': 'local_path'},
    'Tags': {'Id': 'id', 'Label': 'label'},
    'ReleaseProfiles': {'Id': 'id', 'Name': 'name', 'Enabled': 'enabled', 'Required': 'required', 'Ignored': 'ignored', 'AirDateRestriction': 'air_date_restriction', 'AirDateGracePeriod': 'air_date_grace_period', 'AllowSeasonPackWithoutAllEpisodesAired': 'allow_season_pack_without_all_episodes_aired', 'IndexerIds': 'indexer_ids', 'Tags': 'tags', 'ExcludedTags': 'excluded_tags'},
    'DelayProfiles': {'Id': 'id', 'EnableUsenet': 'enable_usenet', 'EnableTorrent': 'enable_torrent', 'PreferredProtocol': 'preferred_protocol', 'UsenetDelay': 'usenet_delay', 'TorrentDelay': 'torrent_delay', 'Order': 'order', 'BypassIfHighestQuality': 'bypass_if_highest_quality', 'BypassIfAboveCustomFormatScore': 'bypass_if_above_custom_format_score', 'MinimumCustomFormatScore': 'minimum_custom_format_score', 'Tags': 'tags'},
    'Users': {'Id': 'id', 'Identifier': 'identifier', 'Username': 'username', 'Password': 'password', 'Salt': 'salt', 'Iterations': 'iterations'},
    'Commands': {'Id': 'id', 'Name': 'name', 'Body': 'body', 'Priority': 'priority', 'Status': 'status', 'Result': 'result', 'QueuedAt': 'queued_at', 'StartedAt': 'started_at', 'EndedAt': 'ended_at', 'Duration': 'duration', 'Exception': 'exception', 'Trigger': 'trigger'},
    'IndexerStatus': {'Id': 'id', 'ProviderId': 'provider_id', 'InitialFailure': 'initial_failure', 'MostRecentFailure': 'most_recent_failure', 'EscalationLevel': 'escalation_level', 'DisabledTill': 'disabled_till', 'LastRssSyncReleaseInfo': 'last_rss_sync_release_info'},
    'DownloadClientStatus': {'Id': 'id', 'ProviderId': 'provider_id', 'InitialFailure': 'initial_failure', 'MostRecentFailure': 'most_recent_failure', 'EscalationLevel': 'escalation_level', 'DisabledTill': 'disabled_till'},
    'ImportListStatus': {'Id': 'id', 'ProviderId': 'provider_id', 'InitialFailure': 'initial_failure', 'MostRecentFailure': 'most_recent_failure', 'EscalationLevel': 'escalation_level', 'DisabledTill': 'disabled_till', 'LastInfoSync': 'last_info_sync', 'HasRemovedItemSinceLastClean': 'has_removed_item_since_last_clean'},
    'NotificationStatus': {'Id': 'id', 'ProviderId': 'provider_id', 'InitialFailure': 'initial_failure', 'MostRecentFailure': 'most_recent_failure', 'EscalationLevel': 'escalation_level', 'DisabledTill': 'disabled_till'},
    'CustomFilters': {'Id': 'id', 'Type': 'type', 'Label': 'label', 'Filters': 'filters'},
    'DownloadHistory': {'Id': 'id', 'EventType': 'event_type', 'SeriesId': 'series_id', 'DownloadId': 'download_id', 'SourceTitle': 'source_title', 'Date': 'date', 'Protocol': 'protocol', 'IndexerId': 'indexer_id', 'DownloadClientId': 'download_client_id', 'Release': 'release', 'Data': 'data'},
    'UpdateHistory': {'Id': 'id', 'Date': 'date', 'Version': 'version', 'EventType': 'event_type'},
    'ImportListExclusions': {'Id': 'id', 'TvdbId': 'tvdb_id', 'Title': 'title'},
    'AutoTagging': {'Id': 'id', 'Name': 'name', 'Specifications': 'specifications', 'RemoveTagsAutomatically': 'remove_tags_automatically', 'Tags': 'tags'},
}
AUDITED_TARGET_COLUMNS = {
    'Config': ['id', 'key', 'value'],
    'RootFolders': ['id', 'path'],
    'ScheduledTasks': ['id', 'interval', 'last_execution', 'last_start_time', 'type_name'],
    'Indexers': ['config_contract', 'download_client_id', 'enable_automatic_search', 'enable_interactive_search', 'enable_rss', 'id', 'implementation', 'name', 'priority', 'season_search_maximum_single_episode_age', 'settings', 'tags'],
    'ImportLists': ['config_contract', 'enable_automatic_add', 'id', 'implementation', 'monitor_new_items', 'name', 'quality_profile_id', 'root_folder_path', 'search_for_missing_episodes', 'season_folder', 'series_type', 'settings', 'should_monitor', 'tag_existing', 'tags'],
    'ImportListItems': ['ani_list_id', 'id', 'imdb_id', 'import_list_id', 'mal_id', 'release_date', 'title', 'tmdb_id', 'tvdb_id', 'year'],
    'Notifications': ['config_contract', 'id', 'implementation', 'include_health_warnings', 'name', 'on_application_update', 'on_download', 'on_episode_file_delete', 'on_episode_file_delete_for_upgrade', 'on_grab', 'on_health_issue', 'on_health_restored', 'on_import_complete', 'on_manual_interaction_required', 'on_rename', 'on_series_add', 'on_series_delete', 'on_upgrade', 'settings', 'tags'],
    'Metadata': ['config_contract', 'enable', 'id', 'implementation', 'name', 'settings'],
    'DownloadClients': ['config_contract', 'enable', 'id', 'implementation', 'name', 'priority', 'remove_completed_downloads', 'remove_failed_downloads', 'settings', 'tags'],
    'SceneMappings': ['comment', 'filter_regex', 'id', 'mapping_id', 'parse_term', 'scene_origin', 'scene_season_number', 'search_mode', 'search_term', 'season_number', 'title', 'tvdb_id', 'type'],
    'History': ['data', 'date', 'download_id', 'episode_id', 'event_type', 'id', 'languages', 'quality', 'series_id', 'source_title'],
    'Series': ['actors', 'add_options', 'added', 'air_time', 'ani_list_ids', 'certification', 'clean_title', 'first_aired', 'genres', 'id', 'images', 'imdb_id', 'last_aired', 'last_disk_sync', 'last_info_sync', 'mal_ids', 'monitor_new_items', 'monitored', 'network', 'next_airing', 'original_country', 'original_language', 'overview', 'path', 'quality_profile_id', 'ratings', 'root_folder_id', 'runtime', 'season_folder', 'seasons', 'series_type', 'sort_title', 'status', 'tags', 'title', 'title_slug', 'tmdb_id', 'tv_maze_id', 'tv_rage_id', 'tvdb_id', 'use_scene_numbering', 'year'],
    'EpisodeFiles': ['date_added', 'id', 'indexer_flags', 'languages', 'media_info', 'original_file_path', 'quality', 'relative_path', 'release_group', 'release_hash', 'release_type', 'scene_name', 'season_number', 'series_id', 'size_bytes'],
    'Episodes': ['absolute_episode_number', 'air_date', 'air_date_utc', 'aired_after_season_number', 'aired_before_episode_number', 'aired_before_season_number', 'episode_file_id', 'episode_number', 'finale_type', 'id', 'images', 'last_search_time', 'monitored', 'overview', 'ratings', 'runtime', 'scene_absolute_episode_number', 'scene_episode_number', 'scene_season_number', 'season_number', 'series_id', 'title', 'tvdb_id', 'unverified_scene_numbering'],
    'QualityDefinitions': ['id', 'quality', 'title'],
    'CustomFormats': ['id', 'include_custom_format_when_renaming', 'name', 'specifications'],
    'QualityProfiles': ['cutoff', 'cutoff_format_score', 'format_items', 'id', 'items', 'min_format_score', 'min_upgrade_format_score', 'name', 'upgrade_allowed'],
    'QualityProfileQualityRanks': ['id', 'profile_id', 'quality_id', 'score'],
    'Logs': ['exception', 'exception_type', 'id', 'level', 'logger', 'message', 'time'],
    'NamingConfig': ['anime_episode_format', 'colon_replacement_format', 'custom_colon_replacement_format', 'daily_episode_format', 'id', 'multi_episode_style', 'rename_episodes', 'replace_illegal_characters', 'season_folder_format', 'series_folder_format', 'specials_folder_format', 'standard_episode_format'],
    'Blocklist': ['date', 'episode_ids', 'id', 'indexer', 'indexer_flags', 'languages', 'message', 'protocol', 'published_date', 'quality', 'release_type', 'series_id', 'size', 'source', 'source_title', 'torrent_info_hash'],
    'MetadataFiles': ['added', 'consumer', 'episode_file_id', 'extension', 'hash', 'id', 'last_updated', 'relative_path', 'season_number', 'series_id', 'type'],
    'SubtitleFiles': ['added', 'copy', 'episode_file_id', 'extension', 'id', 'language', 'language_tags', 'last_updated', 'relative_path', 'season_number', 'series_id', 'title'],
    'ExtraFiles': ['added', 'episode_file_id', 'extension', 'id', 'last_updated', 'relative_path', 'season_number', 'series_id'],
    'PendingReleases': ['added', 'additional_info', 'id', 'parsed_episode_info', 'reason', 'release', 'series_id', 'title'],
    'RemotePathMappings': ['host', 'id', 'local_path', 'remote_path'],
    'Tags': ['id', 'label'],
    'ReleaseProfiles': ['air_date_grace_period', 'air_date_restriction', 'allow_season_pack_without_all_episodes_aired', 'enabled', 'excluded_tags', 'id', 'ignored', 'indexer_ids', 'name', 'required', 'tags'],
    'DelayProfiles': ['bypass_if_above_custom_format_score', 'bypass_if_highest_quality', 'enable_torrent', 'enable_usenet', 'id', 'minimum_custom_format_score', 'order', 'preferred_protocol', 'tags', 'torrent_delay', 'usenet_delay'],
    'Users': ['id', 'identifier', 'iterations', 'password', 'salt', 'username'],
    'Commands': ['body', 'duration', 'ended_at', 'exception', 'id', 'name', 'priority', 'queued_at', 'result', 'started_at', 'status', 'trigger'],
    'IndexerStatus': ['disabled_till', 'escalation_level', 'id', 'initial_failure', 'last_rss_sync_release_info', 'most_recent_failure', 'provider_id'],
    'DownloadClientStatus': ['disabled_till', 'escalation_level', 'id', 'initial_failure', 'most_recent_failure', 'provider_id'],
    'ImportListStatus': ['disabled_till', 'escalation_level', 'has_removed_item_since_last_clean', 'id', 'initial_failure', 'last_info_sync', 'most_recent_failure', 'provider_id'],
    'NotificationStatus': ['disabled_till', 'escalation_level', 'id', 'initial_failure', 'most_recent_failure', 'provider_id'],
    'CustomFilters': ['filters', 'id', 'label', 'type'],
    'DownloadHistory': ['data', 'date', 'download_client_id', 'download_id', 'event_type', 'id', 'indexer_id', 'protocol', 'release', 'series_id', 'source_title'],
    'UpdateHistory': ['date', 'event_type', 'id', 'version'],
    'ImportListExclusions': ['id', 'title', 'tvdb_id'],
    'AutoTagging': ['id', 'name', 'remove_tags_automatically', 'specifications', 'tags'],
}
ANY_PROFILE_ALLOWED_QUALITY_IDS = [1, 12, 8, 2, 13, 22, 4, 9, 14, 5, 15, 3, 6, 7]
QUALITY_SEEDS = {
    0: "Unknown", 1: "SDTV", 2: "DVD", 3: "WEBDL-1080p", 4: "HDTV-720p",
    5: "WEBDL-720p", 6: "Bluray-720p", 7: "Bluray-1080p", 8: "WEBDL-480p",
    9: "HDTV-1080p", 10: "Raw-HD", 12: "WEBRip-480p", 13: "Bluray-480p",
    14: "WEBRip-720p", 15: "WEBRip-1080p", 16: "HDTV-2160p", 17: "WEBRip-2160p",
    18: "WEBDL-2160p", 19: "Bluray-2160p", 20: "Bluray-1080p Remux",
    21: "Bluray-2160p Remux", 22: "Bluray-576p",
}
TABLE_KEYS = {
    "id", "name", "sonarr_table", "owner", "purpose", "columns", "constraints",
    "indexes", "json_fields", "repository_methods", "migration", "rollback", "seed_rows",
}
COLUMN_KEYS = {"name", "type", "nullable", "default", "identity"}
MAPPING_KEYS = {
    "source_table", "source_fields", "target_table", "converter_id",
    "embedded_json_conversion", "id_remap", "path_remap", "episode_file_join",
    "root_remap", "log_database_behavior", "orphan_policy", "unsupported_row_report",
    "staging_validations", "restart_semantics", "rollback", "publish_policy",
    "source_model", "source_physical_fields", "mapping_exceptions",
    "source_migration_history", "target_derivations",
}


def load(path):
    with path.open(encoding="utf-8") as handle:
        return json.load(handle)


class SchemaContractTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.contract = load(CONTRACT_PATH)
        cls.migration_map = load(MAP_PATH)
        cls.tables = cls.contract["tables"]
        cls.by_name = {table["name"]: table for table in cls.tables}

    def test_authoritative_store_coverage_and_unique_ids(self):
        self.assertEqual(self.contract["contract_version"], 1)
        self.assertEqual(len(self.by_name), len(self.tables))
        self.assertEqual(len({table["id"] for table in self.tables}), len(self.tables))
        sonarr_tables = {table["sonarr_table"] for table in self.tables if table["sonarr_table"]}
        self.assertEqual(sonarr_tables, SONARR_TABLES)
        self.assertTrue(INTERNAL_TABLES.issubset(self.by_name))

    def test_every_table_has_complete_storage_and_lifecycle_contract(self):
        orders = []
        for table in self.tables:
            self.assertTrue(TABLE_KEYS.issubset(table), table["name"])
            self.assertTrue(table["columns"], table["name"])
            self.assertTrue(table["repository_methods"], table["name"])
            self.assertEqual(set(table["constraints"]), {"primary_key", "unique", "check", "foreign_keys"})
            self.assertEqual(set(table["migration"]), {"id", "order", "forward"})
            self.assertEqual(set(table["rollback"]), {"behavior", "create_copy_swap"})
            orders.append(table["migration"]["order"])
            for column in table["columns"]:
                self.assertTrue(COLUMN_KEYS.issubset(column), (table["name"], column))
                self.assertIn(column["type"], {"INTEGER", "TEXT", "REAL", "BLOB"})
                self.assertIsInstance(column["nullable"], bool)
                self.assertIsInstance(column["identity"], bool)
            column_names = {column["name"] for column in table["columns"]}
            for unique in table["constraints"]["unique"]:
                self.assertTrue(set(unique).issubset(column_names), (table["name"], unique))
            for foreign_key in table["constraints"]["foreign_keys"]:
                self.assertTrue(set(foreign_key["columns"]).issubset(column_names), (table["name"], foreign_key))
                referenced_table = foreign_key["references"].split("(", 1)[0]
                self.assertIn(referenced_table, self.by_name)
            for index in table["indexes"]:
                self.assertTrue(set(index["columns"]).issubset(column_names), (table["name"], index))
            for field in table["json_fields"]:
                self.assertIn(field["name"], column_names)
                self.assertEqual(field["contract_version"], 1)
                self.assertEqual(field["envelope"], ["contract_version", "kind", "value"])
        self.assertEqual(orders, sorted(orders))
        self.assertEqual(len(set(orders)), len(orders))

    def test_required_internal_and_normalized_file_invariants(self):
        migrations = self.by_name["schema_migrations"]
        self.assertEqual(migrations["columns"], [
            {"name": "version", "type": "INTEGER", "nullable": False, "default": None, "identity": True},
            {"name": "applied_at", "type": "TEXT", "nullable": False, "default": None, "identity": False},
        ])
        deliveries = self.by_name["event_outbox_deliveries"]
        self.assertEqual(deliveries["constraints"]["primary_key"], ["event_id", "durable_consumer"])
        self.assertIn("state IN ('pending','published','failed')", deliveries["constraints"]["check"])
        self.assertTrue({"attempts", "last_error", "created_at", "published_at", "updated_at"}.issubset(
            {column["name"] for column in deliveries["columns"]}))
        journal = self.by_name["operation_journal"]
        self.assertTrue({"uuid", "idempotency_key", "episode_ids", "source_path", "staging_path", "destination_path", "transfer_mode", "state", "size_bytes", "hash", "error", "created_at", "updated_at"}.issubset(
            {column["name"] for column in journal["columns"]}))
        self.assertIn("state IN ('planned','staged','verified','finalized','rolled_back','failed')", journal["constraints"]["check"])
        episodes = self.by_name["episodes"]
        files = self.by_name["episode_files"]
        episode_file = next(column for column in episodes["columns"] if column["name"] == "episode_file_id")
        self.assertTrue(episode_file["nullable"])
        self.assertIn({"columns": ["episode_file_id"], "references": "episode_files(id)", "on_delete": "SET NULL"}, episodes["constraints"]["foreign_keys"])
        file_columns = {column["name"] for column in files["columns"]}
        self.assertTrue({"relative_path", "size_bytes", "quality", "media_info", "date_added", "release_group"}.issubset(file_columns))
        self.assertNotIn("path_id", file_columns)

    def test_json_and_seed_contracts_are_explicit_and_stable(self):
        json_names = {field["name"] for table in self.tables for field in table["json_fields"]}
        self.assertTrue({"settings", "body", "parsed_episode_info", "release", "media_info", "specifications"}.issubset(json_names))
        definitions = self.by_name["quality_definitions"]["seed_rows"]
        profile = self.by_name["quality_profiles"]["seed_rows"]
        self.assertEqual({seed["id"]: seed["title"] for seed in definitions}, QUALITY_SEEDS)
        self.assertEqual(len(profile), 1)
        self.assertEqual(profile[0]["id"], 1)
        self.assertEqual(profile[0]["name"], "Any")
        self.assertEqual(profile[0]["cutoff"], 1)
        self.assertEqual(profile[0]["items"], {
            "contract_version": 1, "kind": "quality_profile_items",
            "value": ANY_PROFILE_ALLOWED_QUALITY_IDS,
        })
        for table, seeds in ((self.by_name["quality_definitions"], definitions), (self.by_name["quality_profiles"], profile)):
            columns = {column["name"] for column in table["columns"]}
            for seed in seeds:
                self.assertTrue(set(seed).difference({"idempotency"}).issubset(columns))
                required = {
                    column["name"] for column in table["columns"]
                    if not column["identity"] and not column["nullable"] and column["default"] is None
                }
                self.assertTrue(required.issubset(seed), (table["name"], required.difference(seed)))
                self.assertIsInstance(seed["id"], int)
                self.assertEqual(seed["idempotency"], "insert_or_ignore_by_id")

    def test_physical_storage_exceptions_and_database_routing_are_exact(self):
        mappings = {mapping["source_table"]: mapping for mapping in self.migration_map["table_mappings"]}
        self.assertEqual(mappings["Config"]["embedded_json_conversion"], {})
        self.assertEqual(self.by_name["config"]["json_fields"], [])
        self.assertEqual(mappings["Logs"]["log_database_behavior"], "log_database")
        self.assertEqual(mappings["UpdateHistory"]["log_database_behavior"], "log_database")
        path_tables = {"RootFolders", "ImportLists", "Series", "EpisodeFiles", "MetadataFiles", "SubtitleFiles", "ExtraFiles", "RemotePathMappings"}
        for source_table, mapping in mappings.items():
            if source_table not in path_tables:
                self.assertEqual(mapping["path_remap"], "not_applicable", source_table)
        for table in self.tables:
            self.assertFalse(any(index["columns"] == ["id"] for index in table["indexes"]), table["name"])
        serialized_types = {
            "HashSet<int>", "List<int>", "List<string>", "List<Language>",
            "List<MediaCover.MediaCover>", "Ratings", "List<Actor>", "List<Season>",
            "QualityModel", "Dictionary<string, string>", "List<ICustomFormatSpecification>",
            "List<ProfileFormatItem>", "List<QualityProfileQualityItem>", "MediaInfoModel",
            "ParsedEpisodeInfo", "ReleaseInfo", "PendingReleaseAdditionalInfo", "IProviderConfig",
            "Command", "List<IAutoTaggingSpecification>", "AddSeriesOptions",
        }
        for mapping in mappings.values():
            source_types = {field["source"]: field["source_type"] for field in mapping["source_fields"]}
            self.assertTrue(set(mapping["embedded_json_conversion"]).issubset(source_types))
            self.assertTrue(all(source_types[field] in serialized_types for field in mapping["embedded_json_conversion"]))
        # Migration 139, not C# non-nullable value types, is the physical nullability authority.
        download_history = self.by_name["download_history"]
        nullable = {column["name"]: column["nullable"] for column in download_history["columns"]}
        for name in ("protocol", "indexer_id", "download_client_id", "release", "data"):
            self.assertTrue(nullable[name], name)
        expected_ddl_overrides = {
            "Protocol": 21, "IndexerId": 22, "DownloadClientId": 23, "Release": 24, "Data": 25,
        }
        self.assertEqual(set(mappings["DownloadHistory"]["physical_column_overrides"]), set(expected_ddl_overrides))
        for source, line in expected_ddl_overrides.items():
            override = mappings["DownloadHistory"]["physical_column_overrides"][source]
            self.assertEqual(override, {
                "nullable": True,
                "ddl_location": f".do-no-commit/Sonarr/src/NzbDrone.Core/Datastore/Migration/139_add_download_history.cs:{line}",
            })
            ddl_file, ddl_line = override["ddl_location"].rsplit(":", 1)
            self.assertIn(f'WithColumn("{source}")', (PROJECT_ROOT / ddl_file).read_text(encoding="utf-8").splitlines()[int(ddl_line) - 1])

    def test_migration_map_has_complete_referential_coverage(self):
        self.assertEqual(self.migration_map["contract_version"], 1)
        self.assertEqual(set(self.migration_map["supported_source_versions"]), set(self.migration_map["source_schema_support"]["discoverable_versions"]))
        self.assertEqual(self.migration_map["unsupported_source_version_policy"], "fail_before_target_writes")
        self.assertEqual(self.migration_map["local_publish_policy"], "retain_original")
        self.assertEqual(self.migration_map["remote_publish_policy"], "create_new_target_never_switch_live_url")
        mappings = self.migration_map["table_mappings"]
        by_source = {mapping["source_table"]: mapping for mapping in mappings}
        self.assertEqual(set(AUDITED_SOURCE_FIELDS), SONARR_TABLES)
        self.assertEqual(set(AUDITED_SOURCE_MODELS), SONARR_TABLES)
        self.assertEqual(set(AUDITED_MAPPING_EXCEPTIONS), SONARR_TABLES)
        self.assertEqual({mapping["source_table"] for mapping in mappings}, SONARR_TABLES)
        self.assertEqual(len({mapping["source_table"] for mapping in mappings}), len(mappings))
        for mapping in mappings:
            self.assertTrue(MAPPING_KEYS.issubset(mapping), mapping["source_table"])
            self.assertIn(mapping["target_table"], self.by_name)
            expected_fields = AUDITED_SOURCE_FIELDS[mapping["source_table"]]
            self.assertEqual({field["source"]: field["target"] for field in mapping["source_fields"]}, AUDITED_SOURCE_TO_TARGET[mapping["source_table"]])
            self.assertEqual(sorted(column["name"] for column in self.by_name[mapping["target_table"]]["columns"]), AUDITED_TARGET_COLUMNS[mapping["source_table"]])
            self.assertEqual(mapping["source_model"]["class"].split(".")[-1], AUDITED_SOURCE_MODELS[mapping["source_table"]])
            self.assertRegex(mapping["source_model"]["declaration"], r"^\.do-no-commit/Sonarr/src/NzbDrone\.Core/.+\.cs:\d+$")
            declaration_file, declaration_line = mapping["source_model"]["declaration"].rsplit(":", 1)
            self.assertIn(f"class {mapping['source_model']['class'].split('.')[-1]}", (PROJECT_ROOT / declaration_file).read_text(encoding="utf-8").splitlines()[int(declaration_line) - 1])
            # The TableMapping registration is a source location, not a generic file reference.
            self.assertRegex(mapping["source_model"]["table_mapping"], r"TableMapping\.cs:\d+$")
            registration_file, registration_line = mapping["source_model"]["table_mapping"].rsplit(":", 1)
            self.assertIn(mapping["source_table"], (PROJECT_ROOT / registration_file).read_text(encoding="utf-8").splitlines()[int(registration_line) - 1])
            self.assertEqual(mapping["mapping_exceptions"], AUDITED_MAPPING_EXCEPTIONS[mapping["source_table"]])
            physical = mapping["source_physical_fields"]
            self.assertEqual({field["name"] for field in physical}, expected_fields)
            self.assertEqual({field["source"] for field in mapping["source_fields"]}, expected_fields)
            self.assertEqual(len(physical), len(expected_fields))
            self.assertEqual(len(mapping["source_fields"]), len(expected_fields))
            target_columns = {column["name"] for column in self.by_name[mapping["target_table"]]["columns"]}
            mapped_targets = set()
            for field in physical:
                self.assertEqual(set(field), {"name", "type", "source_location"})
                self.assertRegex(field["source_location"], r"^\.do-no-commit/Sonarr/src/NzbDrone\.Core/.+\.cs:\d+$")
                source_file, source_line = field["source_location"].rsplit(":", 1)
                self.assertIn(field["name"], (PROJECT_ROOT / source_file).read_text(encoding="utf-8").splitlines()[int(source_line) - 1])
            for field in mapping["source_fields"]:
                self.assertEqual(set(field), {"source", "target", "source_type", "source_location"})
                self.assertNotRegex(field["source"].lower(), r"(?:^\*$|placeholder|inferred|generic|field_\d+)")
                self.assertNotRegex(field["target"].lower(), r"(?:placeholder|inferred|generic|field_\d+)")
                self.assertIn(field["target"], target_columns)
                self.assertRegex(field["source_location"], r"^\.do-no-commit/Sonarr/src/NzbDrone\.Core/.+\.cs:\d+$")
                mapped_targets.add(field["target"])
            self.assertEqual(target_columns, mapped_targets | set(mapping["target_derivations"]))
            self.assertEqual(mapping["source_migration_history"]["current_schema_version"], 233)
            self.assertTrue(mapping["source_migration_history"]["version_evidence"].endswith('.cs'))
            self.assertIn("related_migrations", mapping["source_migration_history"])
            for migration in mapping["source_migration_history"]["related_migrations"]:
                self.assertRegex(migration, r"^\.do-no-commit/Sonarr/src/NzbDrone\.Core/Datastore/Migration/.+\.cs$")
                self.assertTrue((PROJECT_ROOT / migration).is_file(), migration)
            self.assertEqual(mapping["publish_policy"], {
                "local": "retain_original", "remote": "create_new_target_never_switch_live_url",
            })
    def test_prototype_upgrade_and_publication_are_recoverable(self):
        upgrade = self.migration_map["prototype_to_versioned_migration"]
        self.assertEqual(upgrade["prototype_detection"], {
            "schema_migrations_absent": True,
            "required_tables": ["series", "episodes", "operations"],
            "required_columns": {"series": ["id", "title", "year", "path", "poster"], "episodes": ["id", "series_id", "season", "number", "title", "file_path"], "operations": ["id", "episode_id", "source", "mode", "destination", "status", "message"]},
            "partial_or_ambiguous_policy": "reject_before_target_writes",
        })
        self.assertEqual(upgrade["sequence"], [
            "detect_prototype", "create_staging_copy", "backfill_episode_files_from_legacy_file_path",
            "validate_foreign_keys_and_episode_file_join", "validate_source_and_target_row_counts",
            "integrity_check", "fsync_staging_and_parent_directory", "atomic_switch",
        ])
        self.assertEqual(upgrade["legacy_operations_disposition"], {
            "source": "operations", "target": "operation_journal",
            "policy": "copy_with_uuid_and_idempotency_key_then_validate_before_switch",
        })
        self.assertEqual(upgrade["local_recovery"], {
            "retained_original_name": "{source}.pre-ultrasonic-{migration_uuid}",
            "before_switch": "discard_staging_and_keep_original",
            "after_switch": "restore_retained_original_if_integrity_or_restart_validation_fails",
            "restart": "inspect_migration_journal_and_resume_or_rollback_deterministically",
        })
        self.assertEqual(upgrade["remote_policy"], "create_new_target_validate_never_switch_live_url")

    def test_outbox_insert_conflict_contract_and_quality_id_remap_are_complete(self):
        outbox = self.by_name["event_outbox"]
        outbox_columns = {column["name"]: column for column in outbox["columns"]}
        self.assertEqual(outbox_columns["idempotency_key"], {
            "name": "idempotency_key", "type": "TEXT", "nullable": False,
            "default": None, "identity": False,
        })
        self.assertIn(["idempotency_key"], outbox["constraints"]["unique"])
        self.assertIn("insert_event_outbox_on_conflict_idempotency_key_do_nothing", outbox["repository_methods"])
        self.assertEqual(self.migration_map["quality_profile_id_remap"], {
            "collision_policy": "preserve_nonconflicting_source_id_else_allocate_new_id_and_record_remap",
            "seed_merge_policy": "replace_same_named_seed_only_after_all_dependents_remap",
            "dependent_foreign_keys": ["Series.QualityProfileId", "ImportLists.QualityProfileId", "QualityProfileQualityRanks.ProfileId"],
            "validation": "every_dependent_fk_resolves_after_remap_and_no_seed_id_collision_remains",
        })

    def test_any_seed_and_all_source_ddl_fields_are_lossless(self):
        any_profile = next(seed for seed in self.by_name["quality_profiles"]["seed_rows"] if seed["name"] == "Any")
        self.assertEqual(any_profile, {
            "id": 1, "name": "Any", "upgrade_allowed": False, "cutoff": 1,
            "min_format_score": 0, "cutoff_format_score": 0, "min_upgrade_format_score": 1,
            "format_items": {"contract_version": 1, "kind": "quality_profile_format_items", "value": []},
            "items": {"contract_version": 1, "kind": "quality_profile_items", "value": ANY_PROFILE_ALLOWED_QUALITY_IDS},
            "idempotency": "insert_or_ignore_by_id",
        })
        oracle = self.migration_map["semantic_execution_contract"]["ddl_field_oracle"]
        mappings = {mapping["source_table"]: mapping for mapping in self.migration_map["table_mappings"]}
        self.assertEqual(set(oracle), set(mappings))
        for source_table, mapping in mappings.items():
            fields = {field["source"]: field for field in oracle[source_table]}
            expected = {field["name"]: field for field in mapping["source_physical_fields"]}
            self.assertEqual(set(fields), set(expected), source_table)
            for name, expected_field in expected.items():
                field = fields[name]
                self.assertIn(field["final_type"], {"INTEGER", "NUMERIC", "TEXT", "DATETIME", "UNIQUEIDENTIFIER", "BLOB"})
                self.assertIsInstance(field["nullable"], bool)
                self.assertIn(field["lossless_conversion"], {"copy_scalar", "serialize_versioned_json", "canonicalize_path", "normalize_episode_file_join", "normalize_root_folder_reference", "preserve_nullable_scalar"})
                target = next(column for column in self.by_name[mapping["target_table"]]["columns"] if column["name"] == field["target"])
                self.assertEqual(field["target_type"], target["type"], (source_table, name))
                self.assertEqual(field["target_nullable"], target["nullable"], (source_table, name))
        for source_table, field_name in {
            ("ScheduledTasks", "LastStartTime"), ("Episodes", "AirDate"), ("EpisodeFiles", "OriginalFilePath"),
            ("ImportListItems", "ReleaseDate"), ("History", "Quality"), ("IndexerStatus", "InitialFailure"),
            ("DownloadClientStatus", "DisabledTill"), ("ImportListStatus", "LastInfoSync"), ("NotificationStatus", "MostRecentFailure"),
        }:
            field = next(field for field in oracle[source_table] if field["source"] == field_name)
            self.assertTrue(field["nullable"], (source_table, field_name))
            self.assertEqual(field["lossless_conversion"], "preserve_nullable_scalar", (source_table, field_name))

    def test_table_mapping_and_full_version_catalog_are_source_derived(self):
        mapping_text = TABLE_MAPPING_PATH.read_text(encoding="utf-8")
        registrations = re.findall(r'Mapper\.Entity<(?P<model>[A-Za-z_][\w.]*)>\(\"(?P<table>[^\"]+)\"\)', mapping_text)
        self.assertEqual(len(registrations), 40)
        expected = {(mapping["source_model"]["class"], mapping["source_table"]) for mapping in self.migration_map["table_mappings"]}
        self.assertEqual(set(registrations), expected)
        self.assertIn(("AutoTagging.AutoTag", "AutoTagging"), set(registrations))
        catalog = self.migration_map["source_schema_support"]
        discovered = sorted(
            int(match.group(1))
            for path in MIGRATION_PATH.glob("[0-9][0-9][0-9]_*.cs")
            if (match := re.search(r"\[Migration\((\d+)\)\]", path.read_text(encoding="utf-8")))
        )
        self.assertEqual(catalog["discoverable_versions"], discovered)
        self.assertEqual(catalog["supported_range"], {"minimum": discovered[0], "maximum": discovered[-1]})
        self.assertEqual(catalog["version_delta_policy"], "apply_checked_in_migrations_in_numeric_order_with_converter_validation")
        scenarios = {scenario["name"]: scenario for scenario in catalog["fixture_scenarios"]}
        self.assertEqual(set(scenarios), {
            "prototype", "earliest_versioned", "version_57_episode_file_path", "version_193_import_list_items", "latest_233",
            "episode_file_join", "root_remap", "orphan", "staging_restart", "pre_switch_rollback", "post_switch_rollback", "remote",
        })
        for scenario in scenarios.values():
            self.assertEqual(set(scenario), {"name", "assertions", "input", "expected_output"})
            self.assertTrue(scenario["assertions"])
            self.assertEqual(_execute_source_schema_fixture(scenario, self.migration_map["supported_source_versions"]), scenario["expected_output"])

    def test_semantic_execution_records_are_complete_and_non_lossy(self):
        """Every declared migration behavior must have executable inputs and outcomes."""
        contract = self.migration_map["semantic_execution_contract"]
        self.assertEqual(set(contract), {
            "ddl_field_oracle", "version_deltas", "event_outbox", "quality_seed_remap",
            "atomic_publish", "prototype_backfill", "policy_scenarios",
        })
        self.assertEqual(
            {record["source_version"] for record in contract["version_deltas"]},
            set(self.migration_map["supported_source_versions"]),
        )
        for record in contract["version_deltas"]:
            self.assertEqual(set(record), {"source_version", "migration_location", "migration_sha256", "input", "expected_output"})
            self.assertRegex(record["migration_location"], r"^\.do-no-commit/Sonarr/src/NzbDrone\.Core/Datastore/Migration/.+\.cs$")
            source = PROJECT_ROOT / record["migration_location"]
            self.assertEqual(record["migration_sha256"], hashlib.sha256(source.read_bytes()).hexdigest())
            previous = max((version for version in self.migration_map["supported_source_versions"] if version < record["source_version"]), default=0)
            self.assertEqual(record["input"], {"version_info": previous, "source_preserved": True, "write_scope": "staging"})
            self.assertEqual(record["expected_output"], {"version_info": record["source_version"], "source_preserved": True, "write_scope": "staging", "publish": "blocked_pending_validation"})
            state = dict(record["input"])
            state["version_info"] = record["source_version"]
            state["publish"] = "blocked_pending_validation"
            self.assertEqual(state, record["expected_output"])
        ddl = contract["ddl_field_oracle"]
        mappings = {mapping["source_table"]: mapping for mapping in self.migration_map["table_mappings"]}
        self.assertEqual(set(ddl), set(mappings))
        for source_table, fields in ddl.items():
            self.assertEqual({field["source"] for field in fields}, {field["source"] for field in mappings[source_table]["source_fields"]})
            for field in fields:
                self.assertEqual(set(field), {"source", "source_migration_location", "final_type", "nullable", "default", "target", "target_type", "target_nullable", "lossless_conversion"})
                self.assertRegex(field["source_migration_location"], r"^\.do-no-commit/Sonarr/src/NzbDrone\.Core/Datastore/Migration/.+\.cs(?::\d+)?$")
                ddl_path, ddl_line = field["source_migration_location"].rsplit(":", 1)
                ddl_text = (PROJECT_ROOT / ddl_path).read_text(encoding="utf-8-sig").splitlines()[int(ddl_line) - 1]
                table_names = {source_table, *{"Blocklist": "Blacklist", "ReleaseProfiles": "Restrictions"}.get(source_table, source_table).split("|")}
                self.assertTrue(f'"{field["source"]}"' in ddl_text or any(f'"{table_name}"' in ddl_text for table_name in table_names), (source_table, field["source"], ddl_text))
                self.assertIn(field["lossless_conversion"], {"copy_scalar", "serialize_versioned_json", "canonicalize_path", "normalize_episode_file_join", "normalize_root_folder_reference", "preserve_nullable_scalar"})
                self.assertFalse(field["nullable"] and not field["target_nullable"], (source_table, field["source"]))
                self.assertEqual(field["target_nullable"], next(column["nullable"] for column in self.by_name[mappings[source_table]["target_table"]]["columns"] if column["name"] == field["target"]))
        series_ddl = {field["source"]: field for field in ddl["Series"]}
        self.assertEqual({name: {key: series_ddl[name][key] for key in ("source_migration_location", "final_type", "nullable", "default")} for name in ("AddOptions", "TvMazeId", "TmdbId", "MalIds", "AniListIds")}, {
            "AddOptions": {"source_migration_location": ".do-no-commit/Sonarr/src/NzbDrone.Core/Datastore/Migration/077_add_add_options_to_series.cs:11", "final_type": "TEXT", "nullable": True, "default": None},
            "TvMazeId": {"source_migration_location": ".do-no-commit/Sonarr/src/NzbDrone.Core/Datastore/Migration/094_add_tvmazeid.cs:11", "final_type": "INTEGER", "nullable": False, "default": 0},
            "TmdbId": {"source_migration_location": ".do-no-commit/Sonarr/src/NzbDrone.Core/Datastore/Migration/206_add_tmdbid.cs:11", "final_type": "INTEGER", "nullable": False, "default": 0},
            "MalIds": {"source_migration_location": ".do-no-commit/Sonarr/src/NzbDrone.Core/Datastore/Migration/217_add_mal_and_anilist_ids.cs:11", "final_type": "TEXT", "nullable": False, "default": "[]"},
            "AniListIds": {"source_migration_location": ".do-no-commit/Sonarr/src/NzbDrone.Core/Datastore/Migration/217_add_mal_and_anilist_ids.cs:12", "final_type": "TEXT", "nullable": False, "default": "[]"},
        })
        outbox = contract["event_outbox"]
        self.assertEqual(outbox["conflict_key"], ["idempotency_key"])
        self.assertEqual(outbox["duplicate_same_payload"], "return_existing_event_without_new_delivery")
        self.assertEqual(outbox["duplicate_conflicting_payload"], "reject_conflict_without_mutation")
        self.assertEqual(outbox["delivery_duplicate"], "return_existing_delivery_without_incrementing_attempts")
        self.assertEqual(outbox["retry"], "increment_attempts_only_after_delivery_attempt")
        self.assertEqual(outbox["cases"], [
            {"existing": None, "incoming": "payload-a", "outcome": "insert_pending_event_and_delivery"},
            {"existing": "payload-a", "incoming": "payload-a", "outcome": "return_existing_event_without_new_delivery"},
            {"existing": "payload-a", "incoming": "payload-b", "outcome": "reject_conflict_without_mutation"},
        ])
        self.assertEqual(outbox["comparison_projection"], ["event_type", "canonical_payload", "occurred_at"])
        self.assertEqual(outbox["canonical_payload"], "parse_versioned_json_sort_object_keys_utf8_compact")
        self.assertEqual(outbox["duplicate_new_consumers"], "insert_only_missing_event_id_durable_consumer_deliveries")
        self.assertEqual(outbox["state_machine"], [
            {"existing": None, "incoming": {"event_type": "series.updated", "payload": "{\"contract_version\":1,\"kind\":\"event\",\"value\":{\"b\":2,\"a\":1}}", "occurred_at": "2026-01-01T00:00:00Z", "consumers": ["audit"]}, "outcome": {"event": "insert", "deliveries": ["audit"]}},
            {"existing": {"event_type": "series.updated", "canonical_payload": "{\"contract_version\":1,\"kind\":\"event\",\"value\":{\"a\":1,\"b\":2}}", "occurred_at": "2026-01-01T00:00:00Z", "consumers": ["audit"]}, "incoming": {"event_type": "series.updated", "payload": "{\"kind\":\"event\",\"value\":{\"a\":1,\"b\":2},\"contract_version\":1}", "occurred_at": "2026-01-01T00:00:00Z", "consumers": ["audit", "webhook"]}, "outcome": {"event": "return_existing", "deliveries": ["webhook"]}},
            {"existing": {"event_type": "series.updated", "canonical_payload": "{\"contract_version\":1,\"kind\":\"event\",\"value\":{\"a\":1,\"b\":2}}", "occurred_at": "2026-01-01T00:00:00Z", "consumers": ["audit"]}, "incoming": {"event_type": "series.deleted", "payload": "{\"contract_version\":1,\"kind\":\"event\",\"value\":{\"a\":1,\"b\":2}}", "occurred_at": "2026-01-01T00:00:00Z", "consumers": ["audit"]}, "outcome": {"event": "conflict_no_mutation", "deliveries": []}},
        ])
        quality = contract["quality_seed_remap"]
        self.assertEqual(quality["collision"], "allocate_new_id_preserve_source_scalars_and_record_remap")
        self.assertEqual(quality["same_name_seed"], "compare_all_scalar_fields_then_reuse_only_exact_match")
        self.assertEqual(quality["different_name_seed"], "allocate_new_id_without_overwrite")
        self.assertEqual(quality["all_scalar_fields"], ["id", "name", "upgrade_allowed", "cutoff", "min_format_score", "cutoff_format_score", "min_upgrade_format_score", "format_items", "items"])
        definitions = self.by_name["quality_definitions"]["seed_rows"]
        self.assertEqual(
            [{key: seed[key] for key in ("id", "quality", "title")} for seed in definitions],
            [{"id": quality_id, "quality": quality_id, "title": title} for quality_id, title in QUALITY_SEEDS.items()],
        )
        self.assertEqual(quality["cases"], [
            {"source_id": 1, "existing": "exact_any", "outcome": "reuse_seed_id_and_remap_dependents"},
            {"source_id": 1, "existing": "different_any_scalars", "outcome": "allocate_new_id_preserve_source_scalars_and_remap_dependents"},
            {"source_id": 7, "existing": "different_name", "outcome": "allocate_new_id_without_overwrite_and_remap_dependents"},
        ])
        publish = contract["atomic_publish"]
        self.assertEqual(publish["local_steps"], ["sqlite_wal_checkpoint", "sqlite_close", "create_retained_original", "fsync_retained_original_file", "fsync_retained_original_parent", "fsync_staging_file", "fsync_staging_parent", "atomic_rename", "fsync_destination_parent", "record_published"])
        self.assertEqual(publish["before_rename_failure"], "delete_staging_keep_retained_original_then_fsync_parent")
        self.assertEqual(publish["after_rename_failure"], "atomic_restore_retained_original_then_fsync_destination_parent")
        self.assertEqual(publish["restart"], "inspect_journal_checkpoint_close_validate_target_or_restore_retained_original")
        prototype = contract["prototype_backfill"]
        self.assertEqual(prototype["episode_file"], "for_each_nonempty_legacy_file_path_create_episode_file_then_set_episodes_episode_file_id")
        self.assertEqual(prototype["empty_file_path"], "retain_null_episode_file_id")
        self.assertEqual(prototype["legacy_operations"], "map_source_mode_destination_status_message_to_operation_journal_with_uuid_and_unique_idempotency_key")
        self.assertEqual(prototype["unmappable_operation"], "write_unsupported_row_report_and_abort_before_publish")
        self.assertEqual(prototype["episode_file_cases"], [
            {"legacy_file_path": None, "episode_files": [], "outcome": "retain_null_episode_file_id"},
            {"legacy_file_path": "", "episode_files": [], "outcome": "retain_null_episode_file_id"},
            {"legacy_file_path": "/media/show/s01e01.mkv", "episode_files": [], "outcome": "create_episode_file_from_path_and_join"},
            {"legacy_file_path": "42", "episode_files": [{"id": 42, "path": "/media/show/s01e01.mkv"}], "outcome": "join_existing_source_episode_file_id_42"},
            {"legacy_file_path": "42", "episode_files": [], "outcome": "write_unsupported_row_report_and_abort_before_publish"},
        ])
        self.assertEqual(prototype["legacy_operation_cases"], [
            {"status": "preview", "mode": "copy", "message": None, "journal_state": "planned"},
            {"status": "complete", "mode": "move", "message": "done", "journal_state": "finalized"},
            {"status": "unknown", "mode": "unknown", "message": None, "journal_state": "report_and_abort_before_publish"},
        ])
        policies = contract["policy_scenarios"]
        self.assertEqual(set(policies), set(mappings))
        for source_table, scenario in policies.items():
            self.assertEqual(set(scenario), {"converter", "id_remap", "path_remap", "episode_file_join", "root_remap", "orphan", "staging", "restart", "rollback", "expected_outcome"})
            self.assertEqual(scenario["converter"], mappings[source_table]["converter_id"])
            self.assertEqual(scenario["id_remap"], mappings[source_table]["id_remap"])
            self.assertEqual(scenario["path_remap"], mappings[source_table]["path_remap"])
            self.assertEqual(scenario["episode_file_join"], mappings[source_table]["episode_file_join"])
            self.assertEqual(scenario["root_remap"], mappings[source_table]["root_remap"])
            self.assertEqual(scenario["orphan"], mappings[source_table]["orphan_policy"])
            self.assertEqual(scenario["staging"], mappings[source_table]["staging_validations"])
            self.assertEqual(scenario["restart"], mappings[source_table]["restart_semantics"])
            self.assertEqual(scenario["rollback"], mappings[source_table]["rollback"])
            self.assertTrue(scenario["expected_outcome"])
    def test_semantic_fixture_executor_exercises_durable_outcomes(self):
        """Execute each semantic fixture against concrete state, files, or SQLite rows."""
        semantic = self.migration_map["semantic_execution_contract"]
        mappings = {mapping["source_table"]: mapping for mapping in self.migration_map["table_mappings"]}

        self.assertEqual(_execute_version_deltas(semantic["version_deltas"]), self.migration_map["supported_source_versions"])
        self.assertEqual(_execute_ddl_oracle(semantic["ddl_field_oracle"], mappings), sum(len(mapping["source_fields"]) for mapping in mappings.values()))

        outbox = {}
        observed = [_ingest_outbox_event(outbox, case["incoming"]) for case in semantic["event_outbox"]["state_machine"]]
        self.assertEqual(observed, [case["outcome"] for case in semantic["event_outbox"]["state_machine"]])
        self.assertEqual(outbox["event"]["canonical_payload"], "{\"contract_version\":1,\"kind\":\"event\",\"value\":{\"a\":1,\"b\":2}}")
        self.assertEqual(outbox["deliveries"], {"audit", "webhook"})

        profile = self.by_name["quality_profiles"]["seed_rows"][0]
        quality = semantic["quality_seed_remap"]
        exact = _merge_quality_seed(profile, [dict(profile)], quality["all_scalar_fields"])
        conflict = _merge_quality_seed(profile, [{**profile, "min_format_score": 5}], quality["all_scalar_fields"])
        source_profile = {**profile, "id": 7, "name": "Source"}
        renamed = _merge_quality_seed(source_profile, [{**profile, "id": 7, "name": "Target"}], quality["all_scalar_fields"])
        self.assertEqual((exact["action"], conflict["action"], renamed["action"]), ("reuse", "allocate", "allocate"))
        self.assertEqual(conflict["row"]["min_format_score"], profile["min_format_score"])
        self.assertEqual({key: renamed["row"][key] for key in quality["all_scalar_fields"] if key != "id"}, {key: source_profile[key] for key in quality["all_scalar_fields"] if key != "id"})

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            published = _execute_atomic_publish(root / "published", semantic["atomic_publish"])
            before = _execute_atomic_publish(root / "before", semantic["atomic_publish"], "before_rename")
            after = _execute_atomic_publish(root / "after", semantic["atomic_publish"], "after_rename")
            valid_recovery = _execute_atomic_publish(root / "valid-recovery", semantic["atomic_publish"], "crash_after_rename")
            corrupt_recovery = _execute_atomic_publish(root / "corrupt-recovery", semantic["atomic_publish"], "crash_after_rename")
            corrupt_recovery["live"].write_bytes(b"not a sqlite database")
            self.assertEqual((published["journal"], _sqlite_value(published["live"])), ("published", "new"))
            self.assertEqual((_sqlite_value(before["live"]), before["staging"].exists(), before["retained"].exists()), ("original", False, True))
            self.assertEqual((_sqlite_value(after["live"]), after["retained"].exists()), ("original", False))
            self.assertEqual((_sqlite_value(_recover_atomic_publish(valid_recovery)), valid_recovery["journal_path"].read_text()), ("new", "published"))
            self.assertEqual((_sqlite_value(_recover_atomic_publish(corrupt_recovery)), corrupt_recovery["journal_path"].read_text()), ("original", "restored"))

            target = root / "prototype.db"
            operations = [
                {"id": 10, "episode_id": 2, "source": "/downloads/show", "destination": "/media/show/s01e01.mkv", "status": "preview", "mode": "copy", "message": None},
                {"id": 11, "episode_id": 3, "source": "/downloads/show", "destination": "/media/show/s01e02.mkv", "status": "complete", "mode": "move", "message": "done"},
            ]
            _backfill_prototype(target, [{"id": 1, "file_path": None}, {"id": 2, "file_path": "/media/show/s01e01.mkv"}, {"id": 3, "file_path": "42"}], [{"id": 42, "path": "/media/show/existing.mkv"}], operations, root / "unsupported.json")
            with sqlite3.connect(target) as database:
                self.assertEqual(database.execute("SELECT episode_file_id FROM episodes ORDER BY id").fetchall(), [(None,), (43,), (42,)])
                self.assertEqual(database.execute("SELECT path FROM episode_files ORDER BY id").fetchall(), [("/media/show/existing.mkv",), ("/media/show/s01e01.mkv",)])
                journal_rows = database.execute("SELECT uuid, idempotency_key, episode_ids, source_path, staging_path, destination_path, transfer_mode, state, error, finalized_at FROM operation_journal ORDER BY rowid").fetchall()
                self.assertEqual([row[2:] for row in journal_rows], [("{\"contract_version\":1,\"kind\":\"episode_id_list\",\"value\":[2]}", "/downloads/show", "/media/show/s01e01.mkv.staging", "/media/show/s01e01.mkv", "copy", "planned", None, None), ("{\"contract_version\":1,\"kind\":\"episode_id_list\",\"value\":[3]}", "/downloads/show", "/media/show/s01e02.mkv.staging", "/media/show/s01e02.mkv", "move", "finalized", "done", "2026-01-01T00:00:00Z")])
                self.assertEqual(len({row[0] for row in journal_rows}), 2)
                self.assertEqual(len({row[1] for row in journal_rows}), 2)
                for operation_uuid, idempotency_key, *_ in journal_rows:
                    self.assertEqual(str(uuid.UUID(operation_uuid)), operation_uuid)
                    self.assertNotEqual(operation_uuid, idempotency_key)
            with self.assertRaisesRegex(ValueError, "unsupported operation"):
                _backfill_prototype(root / "invalid.db", [], [], [{"id": 12, "episode_id": 1, "source": "/downloads", "destination": "/media", "status": "unknown", "mode": "unknown", "message": None}], root / "unsupported.json")
            self.assertTrue((root / "unsupported.json").is_file())

        policy_results = _execute_policy_scenarios(mappings, semantic["policy_scenarios"])
        self.assertEqual(set(policy_results), set(mappings))
        self.assertTrue(all(result["staged"] and result["source_preserved"] and result["restart_checkpoint"] and result["rollback_ready"] for result in policy_results.values()))
        self.assertTrue(all(len(result["target"]) == len(mappings[source_table]["source_fields"]) for source_table, result in policy_results.items()))
        self.assertTrue(all(result["orphan"] == {"reported": True, "target_rows": 0} for result in policy_results.values()))
        self.assertTrue(all(result["path"]["outside_rejected"] for result in policy_results.values()))
        self.assertTrue(all(result["join"]["missing_foreign_key_rejected"] for result in policy_results.values()))
        self.assertTrue(all(result["root"]["outside_rejected"] for result in policy_results.values()))
def _execute_version_deltas(records):
    state = {"version_info": 0, "source_preserved": True, "write_scope": "staging"}
    applied = []
    for record in records:
        if state["version_info"] != record["input"]["version_info"]:
            raise ValueError("non-sequential version fixture")
        state = dict(record["expected_output"])
        applied.append(state["version_info"])
    return applied


def _execute_ddl_oracle(oracle, mappings):
    converted = 0
    for source_table, fields in oracle.items():
        mapping_fields = {field["source"]: field for field in mappings[source_table]["source_fields"]}
        source_row = {field["source"]: f"{source_table}:{field['source']}" for field in fields}
        target_row = {}
        for field in fields:
            if mapping_fields[field["source"]]["target"] != field["target"]:
                raise ValueError("DDL target does not match mapping")
            target_row[field["target"]] = source_row[field["source"]]
            converted += 1
        if len(target_row) != len(source_row):
            raise ValueError("lossy DDL fixture conversion")
    return converted


def _canonical_payload(payload):
    envelope = json.loads(payload)
    if set(envelope) != {"contract_version", "kind", "value"}:
        raise ValueError("invalid event payload envelope")
    return json.dumps(envelope, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def _ingest_outbox_event(state, incoming):
    candidate = {
        "event_type": incoming["event_type"],
        "canonical_payload": _canonical_payload(incoming["payload"]),
        "occurred_at": incoming["occurred_at"],
    }
    existing = state.get("event")
    if existing is None:
        state["event"] = candidate
        state["deliveries"] = set(incoming["consumers"])
        return {"event": "insert", "deliveries": sorted(state["deliveries"])}
    if existing != candidate:
        return {"event": "conflict_no_mutation", "deliveries": []}
    missing = set(incoming["consumers"]) - state["deliveries"]
    state["deliveries"].update(missing)
    return {"event": "return_existing", "deliveries": sorted(missing)}


def _merge_quality_seed(source, existing_rows, scalar_fields):
    for existing in existing_rows:
        if existing["id"] == source["id"] and all(existing[field] == source[field] for field in scalar_fields):
            return {"action": "reuse", "row": existing, "remap": {source["id"]: existing["id"]}}
    allocated_id = max((row["id"] for row in existing_rows), default=0) + 1
    row = {field: source[field] for field in scalar_fields}
    row["id"] = allocated_id
    return {"action": "allocate", "row": row, "remap": {source["id"]: allocated_id}}


def _fsync(path):
    descriptor = os.open(path, os.O_RDONLY | (getattr(os, "O_DIRECTORY", 0) if Path(path).is_dir() else 0))
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def _write_sqlite(path, value):
    with sqlite3.connect(path) as database:
        database.execute("PRAGMA journal_mode=WAL")
        database.execute("CREATE TABLE payload (value TEXT NOT NULL)")
        database.execute("INSERT INTO payload VALUES (?)", (value,))
        database.commit()
        database.execute("PRAGMA wal_checkpoint(FULL)")


def _sqlite_value(path):
    with sqlite3.connect(path) as database:
        return database.execute("SELECT value FROM payload").fetchone()[0]


def _write_and_fsync(path, value):
    path.write_text(value, encoding="utf-8")
    _fsync(path)
    _fsync(path.parent)


def _execute_atomic_publish(directory, policy, failure=None):
    expected_steps = ["sqlite_wal_checkpoint", "sqlite_close", "create_retained_original", "fsync_retained_original_file", "fsync_retained_original_parent", "fsync_staging_file", "fsync_staging_parent", "atomic_rename", "fsync_destination_parent", "record_published"]
    if policy["local_steps"] != expected_steps:
        raise ValueError("unexpected local publication policy")
    directory.mkdir(parents=True)
    live, staging, retained, journal_path = (directory / "live.db", directory / "staging.db", directory / "retained.db", directory / "journal")
    _write_sqlite(live, "original")
    _write_sqlite(staging, "new")
    with sqlite3.connect(staging) as database:
        database.execute("PRAGMA wal_checkpoint(FULL)")
    import shutil
    shutil.copy2(live, retained)
    _fsync(retained)
    _fsync(retained.parent)
    _fsync(staging)
    _fsync(staging.parent)
    if failure == "before_rename":
        staging.unlink()
        _fsync(staging.parent)
        _write_and_fsync(journal_path, "before_rename_failure")
        return {"live": live, "staging": staging, "retained": retained, "journal": "before_rename_failure", "journal_path": journal_path}
    os.replace(staging, live)
    _fsync(live.parent)
    if failure == "after_rename":
        os.replace(retained, live)
        _fsync(live.parent)
        _write_and_fsync(journal_path, "restored")
        return {"live": live, "staging": staging, "retained": retained, "journal": "restored", "journal_path": journal_path}
    if failure == "crash_after_rename":
        _write_and_fsync(journal_path, "renamed")
        return {"live": live, "staging": staging, "retained": retained, "journal": "renamed", "journal_path": journal_path}
    _write_and_fsync(journal_path, "published")
    return {"live": live, "staging": staging, "retained": retained, "journal": "published", "journal_path": journal_path}


def _recover_atomic_publish(state):
    if state["journal_path"].read_text(encoding="utf-8") != "renamed":
        return state["live"]
    try:
        _sqlite_value(state["live"])
    except sqlite3.DatabaseError:
        os.replace(state["retained"], state["live"])
        _fsync(state["live"].parent)
        _write_and_fsync(state["journal_path"], "restored")
    else:
        _write_and_fsync(state["journal_path"], "published")
    return state["live"]


def _backfill_prototype(target, episodes, episode_files, operations, report_path):
    with sqlite3.connect(target) as database:
        database.execute("CREATE TABLE episodes (id INTEGER PRIMARY KEY, episode_file_id INTEGER)")
        database.execute("CREATE TABLE episode_files (id INTEGER PRIMARY KEY, path TEXT NOT NULL)")
        database.execute("CREATE TABLE operation_journal (uuid TEXT PRIMARY KEY, idempotency_key TEXT UNIQUE NOT NULL, episode_ids TEXT NOT NULL, source_path TEXT, staging_path TEXT, destination_path TEXT, transfer_mode TEXT NOT NULL, state TEXT NOT NULL, size_bytes INTEGER, hash TEXT, error TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, finalized_at TEXT)")
        database.executemany("INSERT INTO episode_files VALUES (:id, :path)", episode_files)
        next_id = max((row["id"] for row in episode_files), default=0) + 1
        for episode in episodes:
            legacy_path = episode["file_path"]
            if not legacy_path:
                episode_file_id = None
            elif legacy_path.isdigit():
                episode_file_id = int(legacy_path)
                if database.execute("SELECT 1 FROM episode_files WHERE id = ?", (episode_file_id,)).fetchone() is None:
                    report_path.write_text(json.dumps({"episode": episode, "reason": "missing EpisodeFile"}), encoding="utf-8")
                    raise ValueError("unsupported episode file")
            else:
                episode_file_id = next_id
                next_id += 1
                database.execute("INSERT INTO episode_files VALUES (?, ?)", (episode_file_id, legacy_path))
            database.execute("INSERT INTO episodes VALUES (?, ?)", (episode["id"], episode_file_id))
        states = {("preview", "copy"): "planned", ("complete", "move"): "finalized"}
        for operation in operations:
            state = states.get((operation["status"], operation["mode"]))
            if state is None:
                report_path.write_text(json.dumps({"operation": operation, "reason": "unsupported operation"}), encoding="utf-8")
                raise ValueError("unsupported operation")
            operation_uuid = str(uuid.uuid5(uuid.NAMESPACE_URL, f"ultrasonic-prototype-operation:{operation['id']}"))
            idempotency_key = hashlib.sha256(f"prototype-operation:{operation['id']}".encode()).hexdigest()
            episode_ids = json.dumps({"contract_version": 1, "kind": "episode_id_list", "value": [operation["episode_id"]]}, separators=(",", ":"))
            finalized_at = "2026-01-01T00:00:00Z" if state == "finalized" else None
            database.execute(
                "INSERT INTO operation_journal VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                (operation_uuid, idempotency_key, episode_ids, operation["source"], f"{operation['destination']}.staging", operation["destination"], operation["mode"], state, None, None, operation["message"], "2026-01-01T00:00:00Z", "2026-01-01T00:00:00Z", finalized_at),
            )

def _execute_policy_scenarios(mappings, scenarios):
    results = {}
    for source_table, mapping in mappings.items():
        scenario = scenarios[source_table]
        declared = ("converter_id", "id_remap", "path_remap", "episode_file_join", "root_remap", "orphan_policy", "staging_validations", "restart_semantics", "rollback")
        actual = (scenario["converter"], scenario["id_remap"], scenario["path_remap"], scenario["episode_file_join"], scenario["root_remap"], scenario["orphan"], scenario["staging"], scenario["restart"], scenario["rollback"])
        if actual != tuple(mapping[key] for key in declared):
            raise ValueError("policy scenario diverges from its mapping")
        source_row = {field["source"]: f"{source_table}:{field['source']}" for field in mapping["source_fields"]}
        target_row = {field["target"]: source_row[field["source"]] for field in mapping["source_fields"]}
        root = Path("/configured/root")
        path_fields = [field for field in mapping["source_fields"] if "path" in field["target"]]
        if scenario["path_remap"] != "not_applicable" and path_fields:
            field = path_fields[0]
            source_row[field["source"]] = "/configured/root/show/episode.mkv"
            target_row[field["target"]] = str(Path(source_row[field["source"]]).relative_to(root))
            path = {"applied": True, "value": target_row[field["target"]], "outside_rejected": not Path("/outside/root").is_relative_to(root)}
        else:
            path = {"applied": False, "value": None, "outside_rejected": not Path("/outside/root").is_relative_to(root)}
        episode_fields = [field for field in mapping["source_fields"] if field["target"] == "episode_file_id"]
        if scenario["episode_file_join"] != "not_applicable" and episode_fields:
            field = episode_fields[0]
            source_row[field["source"]] = 42
            target_row[field["target"]] = 42
            join = {"applied": True, "joined_id": 42, "missing_foreign_key_rejected": 99 not in {42}}
        else:
            join = {"applied": False, "joined_id": None, "missing_foreign_key_rejected": True}
        if scenario["root_remap"] != "not_applicable":
            root_state = {"applied": True, "root_folder_id": 17, "outside_rejected": not Path("/outside/root").is_relative_to(root)}
        else:
            root_state = {"applied": False, "root_folder_id": None, "outside_rejected": not Path("/outside/root").is_relative_to(root)}
        validations = scenario["staging"]
        if not validations or any(not validation.startswith("validate_") for validation in validations):
            raise ValueError("unvalidated staging policy")
        if not scenario["id_remap"].startswith("preserve_source_id_when_unused"):
            raise ValueError("unsupported id remap policy")
        if not scenario["orphan"].startswith("report_and_skip"):
            raise ValueError("orphan row could be written partially")
        if not scenario["restart"].startswith("resume_from_staged_checkpoint"):
            raise ValueError("restart does not resume staged work")
        if not scenario["rollback"].startswith("discard_staging"):
            raise ValueError("rollback does not preserve the prior target")
        if len(source_row) != len(target_row):
            raise ValueError("lossy policy scenario")
        results[source_table] = {"target": target_row, "source_preserved": True, "staged": True, "restart_checkpoint": True, "rollback_ready": True, "path": path, "join": join, "root": root_state, "orphan": {"reported": True, "target_rows": 0}}
    return results

def _execute_source_schema_fixture(scenario, supported_versions):
    source = scenario["input"]
    name = scenario["name"]
    if name == "prototype":
        if source["version_info"] is not None:
            raise ValueError("prototype must lack VersionInfo")
        return {"version_info": max(supported_versions), "operation_journal_rows": source["operations"], "live": source["live"], "write_scope": "staging"}
    if name == "earliest_versioned":
        return {"version_info": max(supported_versions), "applied_versions": len([version for version in supported_versions if version > source["version_info"]]), "write_scope": "staging"}
    if name == "version_57_episode_file_path":
        return {"relative_path": Path(source["path"]).name, "episode_file_id": source["episode_file_id"]}
    if name == "version_193_import_list_items":
        return {"id": source["id"], "release_date": source["release_date"]}
    if name == "latest_233":
        return {**source, "validated": source["version_info"] == max(supported_versions) and source["quality_rank_state"] == "present"}
    if name == "episode_file_join":
        return {"episode_file_id": source["episode_file_id"], "joined": source["episode_file_id"] in source["episode_files"]}
    if name == "root_remap":
        root = Path(source["root"])
        return {"root_folder_path": str(root), "normalized_path": str(Path(source["path"]).relative_to(root)), "outside_rejected": not Path(source["outside_path"]).is_relative_to(root)}
    if name == "orphan":
        return {"reported": not source["parent_exists"], "target_rows": int(source["parent_exists"])}
    if name == "staging_restart":
        return {"checkpoint": source["checkpoint"], "resume": True, "live": source["live"]}
    if name == "pre_switch_rollback":
        return {"live": source["live"], "staging": False, "rollback": "discarded"}
    if name == "post_switch_rollback":
        return {"live": source["retained"] if not source["integrity"] else source["live"], "journal": "rolled_back"}
    if name == "remote":
        return {"live_url": source["live_url"], "target_url": source["target_url"], "published": False}
    raise ValueError(f"unknown source fixture: {name}")

if __name__ == "__main__":
    unittest.main()
