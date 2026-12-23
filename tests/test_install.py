"""Offline checks for install.py: python3 -m unittest tests/test_install.py"""

from __future__ import annotations

import stat
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import install as installer


class InstallTest(unittest.TestCase):
    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        self.layout = installer.Layout(
            self.root / "app", self.root / "data", self.root / "config/hrrdarr.env", self.root / "hrrdarr.service"
        )

    def test_config_is_private_and_upgrades_keep_the_key(self) -> None:
        self.assertEqual(installer.write_config(self.layout, None), 8760)
        first = installer.read_env(self.layout.env)
        self.assertRegex(first["HRRDARR_PROVIDER_KEY"], r"^[0-9a-f]{64}$")
        self.assertEqual(stat.S_IMODE(self.layout.env.stat().st_mode), 0o600)
        self.assertEqual(installer.write_config(self.layout, None), 8760)
        self.assertEqual(installer.read_env(self.layout.env), first)
        self.assertEqual(installer.write_config(self.layout, 9000), 9000)
        moved = installer.read_env(self.layout.env)
        self.assertEqual(moved, first | {"HRRDARR_BIND": "127.0.0.1:9000"})
        self.assertEqual(stat.S_IMODE(self.layout.env.stat().st_mode), 0o600)

    def test_a_library_without_its_key_is_refused(self) -> None:
        self.layout.data.mkdir()
        self.layout.database.touch()
        with self.assertRaisesRegex(installer.InstallError, "Restore that file first"):
            installer.write_config(self.layout, None)
        self.assertFalse(self.layout.env.exists())

    def test_configuration_for_another_prefix_is_refused(self) -> None:
        installer.write_config(self.layout, None)
        other = installer.Layout(self.root / "b", self.root / "elsewhere", self.layout.env, self.layout.unit)
        with self.assertRaisesRegex(installer.InstallError, "elsewhere"):
            installer.write_config(other, None)

    def test_copied_files_drop_the_build_modes(self) -> None:
        source = self.root / "dist"
        (source / "assets").mkdir(parents=True)
        (source / "assets").chmod(0o775)
        (source / "assets/a.js").write_text("x")
        (source / "assets/a.js").chmod(0o664)
        target = self.root / "web"
        installer.copy_private(source, target)
        modes = [stat.S_IMODE(p.stat().st_mode) for p in (target, target / "assets", target / "assets/a.js")]
        self.assertEqual(modes, [0o700, 0o700, 0o600])
        self.assertEqual((target / "assets/a.js").read_text(), "x")

    def test_familiar_media_folders_are_adopted(self) -> None:
        (self.root / "TV Shows").mkdir()
        folders = installer.media_folders(self.root)
        self.assertEqual(folders["tv"], self.root / "TV Shows")
        self.assertEqual(folders["movies"], self.root / "Movies")

    def test_password_limits_count_bytes(self) -> None:
        self.assertIsNotNone(installer.password_problem("short"))
        self.assertIsNone(installer.password_problem("é" * 6))
        self.assertIsNotNone(installer.password_problem("é" * 129))

    def test_paths_systemd_would_reinterpret_are_refused(self) -> None:
        for path in ("/home/a b/x", "/home/50%/x", "/home/$USER/x", "/x\ny"):
            self.assertIsNone(installer.SAFE_PATH.fullmatch(path), path)
        self.assertIsNotNone(installer.SAFE_PATH.fullmatch("/home/me/.local/share/hrrdarr"))


if __name__ == "__main__":
    unittest.main()
