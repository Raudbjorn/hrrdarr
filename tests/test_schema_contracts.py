"""Contract-level tests for the Step 1A schema and Sonarr migration manifests."""

import json
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PARITY = ROOT / "tests" / "parity"
CONTRACT_PATH = PARITY / "schema-contract.json"
MAP_PATH = PARITY / "sonarr-migration-map.json"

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
EXACT_SOURCE_FIELDS = {
    "Config": {"Id", "Key", "Value"},
    "Indexers": {"Id", "Name", "Implementation", "ConfigContract", "Settings", "Tags", "EnableRss", "EnableAutomaticSearch", "EnableInteractiveSearch", "DownloadClientId", "Priority", "SeasonSearchMaximumSingleEpisodeAge"},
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
            for field in table["json_fields"]:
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
        self.assertTrue({"settings", "body", "parsed_release", "media_info", "specifications"}.issubset(json_names))
        definitions = self.by_name["quality_definitions"]["seed_rows"]
        profile = self.by_name["quality_profiles"]["seed_rows"]
        self.assertEqual({seed["id"]: seed["quality"] for seed in definitions}, QUALITY_SEEDS)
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

    def test_migration_map_has_complete_referential_coverage(self):
        self.assertEqual(self.migration_map["contract_version"], 1)
        self.assertEqual(set(self.migration_map["supported_source_versions"]), SUPPORTED_SONARR_SCHEMA_VERSIONS)
        self.assertEqual(self.migration_map["unsupported_source_version_policy"], "fail_before_target_writes")
        self.assertEqual(self.migration_map["local_publish_policy"], "retain_original")
        self.assertEqual(self.migration_map["remote_publish_policy"], "create_new_target_never_switch_live_url")
        mappings = self.migration_map["table_mappings"]
        by_source = {mapping["source_table"]: mapping for mapping in mappings}
        for source_table, expected_fields in EXACT_SOURCE_FIELDS.items():
            self.assertEqual({field["source"] for field in by_source[source_table]["source_fields"]}, expected_fields)
        self.assertEqual({mapping["source_table"] for mapping in mappings}, SONARR_TABLES)
        self.assertEqual(len({mapping["source_table"] for mapping in mappings}), len(mappings))
        for mapping in mappings:
            self.assertTrue(MAPPING_KEYS.issubset(mapping), mapping["source_table"])
            self.assertIn(mapping["target_table"], self.by_name)
            self.assertTrue(mapping["source_fields"])
            self.assertEqual(
                len({field["source"] for field in mapping["source_fields"]}),
                len(mapping["source_fields"]),
            )
            target_columns = {column["name"] for column in self.by_name[mapping["target_table"]]["columns"]}
            for field in mapping["source_fields"]:
                self.assertEqual(set(field), {"source", "target"})
                self.assertNotEqual(field["source"], "*")
                self.assertIn(field["target"], target_columns)
            self.assertEqual(mapping["publish_policy"], {
                "local": "retain_original", "remote": "create_new_target_never_switch_live_url",
            })


if __name__ == "__main__":
    unittest.main()
