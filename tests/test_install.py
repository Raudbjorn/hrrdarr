"""Offline checks for install.py: python3 -m unittest tests/test_install.py"""

from __future__ import annotations

import socket
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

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
        # The running service still uses the old port until the new files are in place.
        self.assertEqual(installer.read_env(self.layout.env), first)
        installer.save_port(self.layout, 9000)
        moved = installer.read_env(self.layout.env)
        self.assertEqual(moved, first | {"HRRDARR_BIND": "127.0.0.1:9000"})
        self.assertEqual(stat.S_IMODE(self.layout.env.stat().st_mode), 0o600)

    def test_an_occupied_port_is_refused_before_anything_changes(self) -> None:
        with socket.socket() as other, socket.socket() as own:
            for listener in (other, own):
                listener.bind(("127.0.0.1", 0))
                listener.listen()
            taken, current = other.getsockname()[1], own.getsockname()[1]
            with self.assertRaisesRegex(installer.InstallError, f"Port {taken} is in use"):
                installer.check_port(self.layout, taken, running=False)
            installer.write_config(self.layout, current)
            # The running service holds its own port; moving onto someone else's still fails.
            installer.check_port(self.layout, None, running=True)
            with self.assertRaisesRegex(installer.InstallError, f"Port {taken} is in use"):
                installer.check_port(self.layout, taken, running=True)
            with self.assertRaisesRegex(installer.InstallError, f"Port {current} is in use"):
                installer.check_port(self.layout, None, running=False)

    def test_a_generated_password_is_shown_before_folders_are_touched(self) -> None:
        said: list[str] = []
        answers = installer.Answers("me", "generated-secret", True, self.root)
        api = mock.Mock(origin="http://127.0.0.1:1", wait=lambda: {"configured": False})
        with mock.patch.multiple(
            installer,
            check_host=mock.DEFAULT, check_port=mock.DEFAULT, build=mock.DEFAULT, install_files=mock.DEFAULT,
            start_service=mock.DEFAULT, create_owner=mock.DEFAULT, quiet=lambda *_: True, say=said.append,
            interview=lambda _: answers, Api=lambda _: api, register_media=mock.Mock(side_effect=OSError("denied")),
        ), self.assertRaises(OSError):
            installer.install(installer.parse(["--yes", "--no-open"]), self.layout)
        self.assertTrue(any("generated-secret" in line for line in said))

    def test_a_failed_copy_leaves_the_running_port_recorded(self) -> None:
        installer.write_config(self.layout, 8761)
        with mock.patch.multiple(
            installer,
            check_host=mock.DEFAULT, check_port=mock.DEFAULT, build=mock.DEFAULT, quiet=lambda *_: True,
            say=mock.DEFAULT, interview=mock.DEFAULT, install_files=mock.Mock(side_effect=OSError("disk full")),
        ), self.assertRaises(OSError):
            installer.install(installer.parse(["--yes", "--port", "9000"]), self.layout)
        self.assertEqual(installer.configured_port(installer.read_env(self.layout.env)), 8761)

    def test_a_rerun_without_an_administrator_is_not_reported_as_done(self) -> None:
        self.layout.data.mkdir()
        self.layout.database.touch()
        api = mock.Mock(origin="http://127.0.0.1:1", wait=lambda: {"configured": False})
        with mock.patch.multiple(
            installer,
            check_host=mock.DEFAULT, check_port=mock.DEFAULT, build=mock.DEFAULT, write_config=mock.DEFAULT,
            install_files=mock.DEFAULT, save_port=mock.DEFAULT, start_service=mock.DEFAULT,
            quiet=lambda *_: True, say=mock.DEFAULT, Api=lambda _: api,
        ), self.assertRaisesRegex(installer.InstallError, "no administrator yet.*\\.setup"):
            installer.install(installer.parse(["--yes"]), self.layout)

    def test_a_lost_connection_does_not_stop_folder_registration(self) -> None:
        said: list[str] = []
        api = mock.Mock(call=mock.Mock(side_effect=[ConnectionRefusedError(), (201, {})]))
        with mock.patch.object(installer, "say", said.append):
            installer.register_media(api, self.root)
        self.assertEqual(api.call.call_count, 2)
        self.assertIn("did not answer", said[0])
        self.assertTrue(said[1].startswith("  Movies:"))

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
