from __future__ import annotations

import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COMPOSE = (ROOT / "tests/e2e/docker-compose.yml").read_text()


class DownloadClientFixtureTests(unittest.TestCase):
    def test_qbittorrent_fixture_has_a_real_password_hash_and_download_paths(self):
        fixture = (ROOT / "tests/e2e/fixtures/qbittorrent/qBittorrent.conf").read_text()
        self.assertIn("WebUI\\Username=ultrasonic", fixture)
        self.assertRegex(fixture, r"WebUI\\Password_PBKDF2=@ByteArray\([A-Za-z0-9+/]+=*:[A-Za-z0-9+/]+=*\)")
        self.assertIn("Session\\DefaultSavePath=/downloads", fixture)
        seed = (ROOT / "tests/e2e/fixtures/qbittorrent/seed-category.sh").read_text()
        self.assertIn("/api/v2/torrents/createCategory", seed)
        self.assertIn("savePath=/downloads/tv", seed)

    def test_sabnzbd_fixture_has_credentials_api_key_categories_and_paths(self):
        fixture = (ROOT / "tests/e2e/fixtures/sabnzbd/sabnzbd.ini").read_text()
        for expected in ("username = ultrasonic", "password = ultrasonic-password", "api_key = ultrasonic-sab-api-key", "complete_dir = /downloads/complete", "[categories]", "[[tv]]", "dir = tv"):
            self.assertIn(expected, fixture)

    def test_compose_mounts_seed_configs_and_healthchecks_authenticate(self):
        for expected in ("./fixtures/qbittorrent:/seed:ro", "./fixtures/sabnzbd:/seed:ro", "/seed/seed-category.sh", "api?mode=version&apikey=ultrasonic-sab-api-key"):
            self.assertIn(expected, COMPOSE)


if __name__ == "__main__":
    unittest.main()
