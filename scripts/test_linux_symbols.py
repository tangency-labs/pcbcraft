"""Match stripped Linux binaries to their separate debug files by GNU build ID."""

from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile
import unittest

TOOLS = ("cc", "readelf", "objcopy", "strip", "nm", "addr2line")
PROGRAM = "#include <stdio.h>\n\nint main(void) {\n    puts(\"%s\");\n    return 0;\n}\n"


@unittest.skipUnless(all(shutil.which(tool) for tool in TOOLS), "requires a C compiler and GNU binutils")
class LinuxSymbolTests(unittest.TestCase):
    def setUp(self):
        self.package = runpy.run_path(str(Path(__file__).with_name("package-desktop.py")))
        self.work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.work)
        self.symbols = self.work / "symbols"

    def compile(self, name, text="packaged", *flags):
        """Build a small program whose build ID changes with its text."""
        source = self.work / f"{name}.c"
        source.write_text(PROGRAM % text, encoding="utf-8")
        binary = self.work / name
        subprocess.run(["cc", *flags, "-Wl,--build-id", "-o", binary, source], check=True)
        return binary

    def test_stripped_binary_resolves_a_known_frame_to_its_source_line(self):
        binary = self.compile("editor", "packaged", "-g")
        self.package["keep_linux_symbols"](binary, self.symbols)
        subprocess.run(["strip", "--strip-all", binary], check=True)
        identifier = self.package["build_id"](binary)
        self.assertTrue((self.symbols / ".build-id" / identifier[:2] / f"{identifier[2:]}.debug").is_file())
        function, source, line = self.package["verify_known_frame"](binary, self.symbols, "main", self.work / "editor.c")
        self.assertEqual((function, source, line), ("main", self.work / "editor.c", 3))

    def test_binary_without_line_tables_is_refused(self):
        binary = self.compile("editor")
        with self.assertRaisesRegex(ValueError, "editor has no source line information"):
            self.package["keep_linux_symbols"](binary, self.symbols)
        self.assertFalse(self.symbols.exists())

    def test_missing_symbols_name_the_build_id(self):
        binary = self.compile("editor", "packaged", "-g")
        identifier = self.package["build_id"](binary)
        with self.assertRaisesRegex(ValueError, f"No symbols for editor with build ID {identifier}"):
            self.package["verify_known_frame"](binary, self.symbols, "main", self.work / "editor.c")

    def test_mismatched_symbols_are_refused(self):
        binary = self.compile("editor", "packaged", "-g")
        other = self.compile("other", "another build", "-g")
        self.package["keep_linux_symbols"](other, self.symbols)
        expected = self.package["build_id"](binary)
        found = self.package["build_id"](other)
        stored = self.symbols / ".build-id" / found[:2] / f"{found[2:]}.debug"
        wrong = self.symbols / ".build-id" / expected[:2] / f"{expected[2:]}.debug"
        wrong.parent.mkdir(parents=True, exist_ok=True)
        stored.rename(wrong)
        with self.assertRaisesRegex(ValueError, f"build ID {found}, not {expected}"):
            self.package["verify_known_frame"](binary, self.symbols, "main", self.work / "editor.c")

    def test_frame_in_another_source_file_is_refused(self):
        binary = self.compile("editor", "packaged", "-g")
        self.package["keep_linux_symbols"](binary, self.symbols)
        with self.assertRaisesRegex(ValueError, "main resolved to .*editor.c:3, expected .*elsewhere.c"):
            self.package["verify_known_frame"](binary, self.symbols, "main", self.work / "elsewhere.c")


if __name__ == "__main__":
    unittest.main()
