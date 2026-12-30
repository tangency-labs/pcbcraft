"""Linux desktop packaging follows the build host's architecture."""

from pathlib import Path
import runpy
import tempfile
import tomllib
import unittest
from unittest.mock import Mock, patch

SCRIPT = Path(__file__).with_name("package-desktop.py")
ROOT = SCRIPT.parents[1]
READELF = "  0x0010:   Name: GLIBC_2.17  Flags: none  Version: 2\n  0x0020:   Name: GLIBC_2.35  Flags: none  Version: 3\n"


class LinuxArchitectureTests(unittest.TestCase):
    def setUp(self):
        self.script = runpy.run_path(str(SCRIPT))

    def test_linux_aarch64_is_a_packaging_host(self):
        self.assertEqual(self.script["TARGETS"]["linux-aarch64"], "aarch64-unknown-linux-gnu")

    def test_deb_and_rpm_name_the_architecture_of_the_packaged_binaries(self):
        manifest = (ROOT / "packaging/linux/nfpm.yaml").read_text(encoding="utf-8")
        self.assertIn("arch: ${PCBCRAFT_PACKAGE_ARCH}\n", manifest)
        package_linux = self.script["package_linux"]
        for platform, architecture in (("linux-x86_64", "amd64"), ("linux-aarch64", "arm64")):
            with self.subTest(platform=platform), tempfile.TemporaryDirectory() as tmp:
                command = Mock(return_value=READELF)
                portable = Path(tmp) / f"pcbcraft-1.2.3-{platform}"
                with patch.dict(package_linux.__globals__, command=command):
                    package_linux(platform, Path(tmp), Path(tmp) / "resources", portable, "1.2.3")
                packagers = [call for call in command.call_args_list if call.args[0] == "nfpm"]
                self.assertEqual([call.args[call.args.index("--packager") + 1] for call in packagers], ["deb", "rpm"])
                for call in packagers:
                    self.assertEqual(call.kwargs["env"]["PCBCRAFT_PACKAGE_ARCH"], architecture)
                    self.assertEqual(call.kwargs["env"]["PCBCRAFT_GLIBC_MIN"], "2.35")

    def test_aarch64_host_builds_every_linux_package_with_its_own_notices(self):
        package = self.script["package"]
        target = "aarch64-unknown-linux-gnu"
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            binaries = work / "bin"
            binaries.mkdir()
            for program in ("pcbcraft", "pcbcraft-cli", "pcbcraft-cli-bundle", "pcbcraft-appimage"):
                (binaries / program).write_bytes(b"program")
            mocks = dict(
                command=Mock(return_value=f"rustc 1.95.0\nhost: {target}\n"),
                stage_resources=Mock(side_effect=lambda destination, _target: destination.mkdir(parents=True)),
                smoke_cli=Mock(),
                smoke_cancellation=Mock(),
                package_linux=Mock(),
                package_appimage=Mock(),
            )
            with patch.dict(package.__globals__, mocks):
                package("linux-aarch64", binaries, work / "out")
            self.assertEqual(mocks["stage_resources"].call_args.args[1], target)
            self.assertEqual(mocks["package_linux"].call_args.args[0], "linux-aarch64")
            self.assertEqual(mocks["package_appimage"].call_args.args[-1], target)
            version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
            stem = f"pcbcraft-{version}-linux-aarch64"
            names = sorted(path.name for path in (work / "out").iterdir())
            self.assertEqual(names, ["SHA256SUMS.txt", f"{stem}-cli.tar.gz", f"{stem}.tar.gz"])

    def test_aarch64_host_keeps_the_symbols_of_every_stripped_binary(self):
        package = self.script["package"]
        target = "aarch64-unknown-linux-gnu"
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            binaries = work / "bin"
            binaries.mkdir()
            for program in ("pcbcraft", "pcbcraft-cli", "pcbcraft-cli-bundle", "pcbcraft-appimage"):
                (binaries / program).write_bytes(b"program")

            def stage(destination, _target):
                destination.mkdir(parents=True)
                (destination / "BUILD.txt").write_text(f"Target: {target}\n", encoding="utf-8")

            def strip(symbols, *pairs):
                symbols.mkdir(exist_ok=True)
                return [original.name for original, _ in pairs]

            mocks = dict(
                command=Mock(return_value=f"rustc 1.101.0\nhost: {target}\n"),
                stage_resources=Mock(side_effect=stage),
                strip_linux=Mock(side_effect=strip),
                smoke_cli=Mock(),
                smoke_cancellation=Mock(),
                package_linux=Mock(),
                package_appimage=Mock(),
            )
            with patch.dict(package.__globals__, mocks):
                package("linux-aarch64", binaries, work / "out", work / "symbols")
            self.assertEqual(
                (work / "symbols" / "BUILD.txt").read_text(encoding="utf-8"),
                f"Target: {target}\nBuild ID pcbcraft-cli\nBuild ID pcbcraft\nBuild ID pcbcraft-cli-bundle\n",
            )
            self.assertFalse((work / "out" / "symbols").exists())
            self.assertEqual(mocks["package_linux"].call_args.args[0], "linux-aarch64")

    def test_appimage_carries_the_notices_of_its_own_target(self):
        package_appimage = self.script["package_appimage"]
        for target in ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"):
            with self.subTest(target=target), tempfile.TemporaryDirectory() as tmp:
                work = Path(tmp)
                portable = work / "pcbcraft-1.2.3-linux"
                for folder in (portable, work / "resources", work / "artifacts"):
                    folder.mkdir()
                for program in ("pcbcraft", "pcbcraft-cli"):
                    (portable / program).write_bytes(b"program")
                mocks = dict(
                    command=Mock(return_value="pcbcraft-cli 1.2.3\n"),
                    dependency_notices=Mock(side_effect=lambda target, _programs: f"Notices for {target}\n"),
                )
                with patch.dict(package_appimage.__globals__, mocks), patch("subprocess.run"):
                    package_appimage(work, work / "artifacts", work / "resources", portable, work / "pcbcraft-appimage", "1.2.3", target)
                mocks["dependency_notices"].assert_called_once_with(target, ("pcbcraft", "pcbcraft-cli", "pcbcraft-appimage"))
                notices = work / "PCBcraft.AppDir/usr/share/doc/pcbcraft/THIRD-PARTY-LICENSES.txt"
                self.assertEqual(notices.read_text(encoding="utf-8"), f"Notices for {target}\n")


if __name__ == "__main__":
    unittest.main()
