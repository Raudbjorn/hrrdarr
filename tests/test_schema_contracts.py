"""Contract-level tests for the Step 1A schema and Sonarr migration manifests."""

import json
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PARITY = ROOT / "tests" / "parity"
CONTRACT_PATH = PARITY / "schema-contract.json"
MAP_PATH = PARITY / "sonarr-migration-map.json"
PROJECT_ROOT = ROOT if (ROOT / ".do-no-commit" / "Sonarr").is_dir() else ROOT.parents[1]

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

    def test_migration_map_has_complete_referential_coverage(self):
        self.assertEqual(self.migration_map["contract_version"], 1)
        self.assertEqual(set(self.migration_map["supported_source_versions"]), SUPPORTED_SONARR_SCHEMA_VERSIONS)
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
            self.assertEqual(mapping["source_model"]["class"], AUDITED_SOURCE_MODELS[mapping["source_table"]])
            self.assertRegex(mapping["source_model"]["declaration"], r"^\.do-no-commit/Sonarr/src/NzbDrone\.Core/.+\.cs:\d+$")
            declaration_file, declaration_line = mapping["source_model"]["declaration"].rsplit(":", 1)
            self.assertIn(f"class {mapping['source_model']['class']}", (PROJECT_ROOT / declaration_file).read_text(encoding="utf-8").splitlines()[int(declaration_line) - 1])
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


if __name__ == "__main__":
    unittest.main()
