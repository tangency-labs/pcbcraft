"""Check the isolated dock workspace without launching a GUI or fetching crates."""
from pathlib import Path
import runpy
import tempfile
import tomllib
import unittest
from unittest.mock import patch

dock = runpy.run_path(str(Path(__file__).with_name("dock-guest.py")))


class DockGuestTests(unittest.TestCase):
    def test_pin_and_destination_checked_before_writing(self):
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder)
            output = source / "guest"
            with patch("subprocess.check_output", return_value="other"):
                with self.assertRaisesRegex(ValueError, "Expected SolidCraft"):
                    dock["prepare"](source, output)
            self.assertFalse(output.exists())
            output.mkdir()
            with patch("subprocess.check_output", return_value=dock["PIN"]):
                with self.assertRaisesRegex(ValueError, "new build directory"):
                    dock["prepare"](source, output)

    def test_guest_uses_dock_and_preserves_build_lock(self):
        with tempfile.TemporaryDirectory() as folder, patch("subprocess.check_output", return_value=dock["PIN"]):
            source = Path(folder)
            output = source / "guest"
            dock["prepare"](source, output)
            manifest = tomllib.loads((output / "Cargo.toml").read_text())
            self.assertEqual(manifest["dependencies"]["craft-dock"]["path"], str(source / "crates/craft-dock"))
            self.assertNotIn("craft-embed", manifest["dependencies"])
            self.assertTrue(Path(manifest["bin"][0]["path"]).is_file())
            (output / "Cargo.lock").write_text("retain")
            dock["prepare"](source, output)
            self.assertEqual((output / "Cargo.lock").read_text(), "retain")
