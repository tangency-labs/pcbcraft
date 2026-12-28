"""Run the optional Mac CLI packaging path against simulated Apple tools, and stage the Linux AppDir."""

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


class AppImageTests(unittest.TestCase):
    def stage(self, tmp, arch="x86_64"):
        """Stage the Linux AppDir with the packer and the image runs replaced by recorders."""
        package = runpy.run_path(str(Path(__file__).with_name("package-desktop.py")))["package_appimage"]
        work = Path(tmp)
        resources, artifacts, portable = work / "resources", work / "artifacts", work / f"pcbcraft-1-linux-{arch}"
        for folder in (resources, artifacts, portable):
            folder.mkdir()
        for program in ("pcbcraft", "pcbcraft-cli"):
            (portable / program).touch()
        target = f"{arch}-unknown-linux-gnu"
        stubs = dict(command=Mock(return_value="pcbcraft-cli 1\n"), dependency_notices=Mock(return_value=f"Notices for {target}"), subprocess=Mock())
        with patch.dict(package.__globals__, stubs):
            package(work, artifacts, resources, portable, work / "pcbcraft-appimage", "1", target)
        stubs["dependency_notices"].assert_called_once_with(target, ("pcbcraft", "pcbcraft-cli", "pcbcraft-appimage"))
        return work / "PCBcraft.AppDir", stubs["command"]

    def test_appdir_includes_notices_for_its_target(self):
        for arch in ("x86_64", "aarch64"):
            with self.subTest(arch=arch), tempfile.TemporaryDirectory() as tmp:
                appdir, _ = self.stage(tmp, arch)
                notice = appdir / "usr/share/doc/pcbcraft/THIRD-PARTY-LICENSES.txt"
                self.assertEqual(notice.read_text(encoding="utf-8"), f"Notices for {arch}-unknown-linux-gnu")

    def test_appdir_carries_themed_icons_for_desktop_integration(self):
        with tempfile.TemporaryDirectory() as tmp:
            appdir, _ = self.stage(tmp)
            icons = appdir / "usr/share/icons/hicolor"
            # AppImageLauncher installs the menu icon from these folders, under the desktop entry's Icon= name.
            self.assertIn("Icon=io.tangencylabs.pcbcraft\n", (appdir / "io.tangencylabs.pcbcraft.desktop").read_text(encoding="utf-8"))
            self.assertEqual((icons / "256x256/apps/io.tangencylabs.pcbcraft.png").read_bytes(), (appdir / ".DirIcon").read_bytes())
            self.assertTrue((icons / "scalable/apps/io.tangencylabs.pcbcraft.svg").is_file())

    def test_packer_does_not_inherit_a_launcher_image_selector(self):
        # The packer carries no type marker, so an inherited TARGET_APPIMAGE would start that image instead of packing.
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, TARGET_APPIMAGE="/other.AppImage"):
            _, command = self.stage(tmp)
        pack = command.call_args_list[0]
        self.assertEqual(pack.args[1], "pack")
        self.assertNotIn("TARGET_APPIMAGE", pack.kwargs["env"])
