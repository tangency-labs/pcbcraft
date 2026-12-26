"""Run the optional Mac CLI packaging path against simulated Apple tools."""

from contextlib import redirect_stderr
import io
import os
from pathlib import Path
import runpy
import shutil
import tempfile
import unittest
from unittest.mock import Mock, patch


@unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "requires native Bash")
class MacCliTests(unittest.TestCase):
    def test_intel_macos_package_uses_x86_64_binaries_and_dmg_pipeline(self):
        module = runpy.run_path(str(Path(__file__).with_name("package-desktop.py")))
        self.assertEqual(module["TARGETS"]["macos-x86_64"], "x86_64-apple-darwin")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            work, artifacts, resources = root / "work", root / "artifacts", root / "resources"
            binaries = work / "macos" / "x86_64-apple-darwin" / "release"
            binaries.parent.mkdir(parents=True)
            artifacts.mkdir()
            resources.mkdir()
            desktop, launcher = root / "pcbcraft", root / "pcbcraft-cli-bundle"
            desktop.touch()
            launcher.touch()
            command = Mock()
            with patch.dict(module["package_macos"].__globals__, command=command):
                module["package_macos"](work, artifacts, resources, desktop, launcher, "macos-x86_64")

            self.assertEqual(
                command.call_args.args,
                ("bash", "packaging/macos/package.sh", "--arch", "x86_64", "--skip-build"),
            )
            self.assertEqual(command.call_args.kwargs["env"]["CARGO_TARGET_DIR"], str(work / "macos"))
            self.assertTrue((binaries / desktop.name).is_symlink())
            self.assertTrue((binaries / launcher.name).is_symlink())

    def test_intel_macos_cross_build_requires_rosetta_on_apple_silicon(self):
        module = runpy.run_path(str(Path(__file__).with_name("package-desktop.py")))
        command = Mock()
        with patch.dict(module["validate_host"].__globals__, command=command):
            module["validate_host"]("macos-x86_64", "aarch64-apple-darwin")
        command.assert_called_once_with("arch", "-x86_64", "/usr/bin/true")

    def test_non_intel_cross_targets_still_require_native_runners(self):
        module = runpy.run_path(str(Path(__file__).with_name("package-desktop.py")))
        with self.assertRaisesRegex(ValueError, "requires a native x86_64-pc-windows-msvc runner"):
            module["validate_host"]("windows-x64", "aarch64-apple-darwin")

    def test_only_accepted_zip_joins_verified_dmg(self):
        package = runpy.run_path(str(Path(__file__).with_name("package-desktop.py")))["optional_macos_cli"]
        for outcome in ("adhoc", "sign", "verify", "reject", "smoke", "accept"):
            with self.subTest(outcome=outcome), tempfile.TemporaryDirectory() as tmp:
                work = Path(tmp)
                resources, artifacts = work / "resources", work / "artifacts"
                resources.mkdir()
                artifacts.mkdir()
                dmg = artifacts / "verified.dmg"
                dmg.write_bytes(b"verified")
                cli = work / "pcbcraft-cli"
                cli.touch()
                tools = work / "apple-tools.sh"
                tools.write_text("""
codesign() { [[ " $* " != *" --$OUTCOME "* ]]; }
ditto() { printf 'submitted' > "${!#}"; }
xcrun() { echo "simulated notarization"; }
plutil() {
  cat >/dev/null
  if [[ "$2" == status && "$OUTCOME" != reject ]]; then echo Accepted; fi
}
spctl() { exit 1; }
""", encoding="utf-8")
                env = dict(BASH_ENV=str(tools), OUTCOME=outcome, APPLE_ID="test", APPLE_PASSWORD="test",
                           APPLE_TEAM_ID="test", MACOS_SIGN_IDENTITY="-" if outcome == "adhoc" else "test")
                failure = ValueError("smoke failed") if outcome == "smoke" else None
                with patch.dict(os.environ, env), patch.dict(package.__globals__, smoke_cli=Mock(side_effect=failure)), \
                        redirect_stderr(io.StringIO()) as warnings:
                    package(work, artifacts, resources, cli, work / "standalone", "1")
                self.assertEqual(dmg.read_bytes(), b"verified")
                archive = artifacts / "standalone.zip"
                if outcome == "accept":
                    self.assertEqual(archive.read_bytes(), b"submitted")
                else:
                    self.assertFalse(archive.exists())
                self.assertEqual(bool(warnings.getvalue()), outcome not in ("adhoc", "accept"))
