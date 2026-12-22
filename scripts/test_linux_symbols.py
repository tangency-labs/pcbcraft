"""Match stripped Linux binaries to their separate debug files by GNU build ID."""

from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest

TOOLS = ("cc", "readelf", "objcopy", "strip", "nm", "addr2line")
PROGRAM = "#include <stdio.h>\n\nint main(void) {\n    puts(\"%s\");\n    return 0;\n}\n"


class SymbolsDirectoryTests(unittest.TestCase):
    def test_symbols_directory_overlapping_the_output_is_refused_before_packaging(self):
        package = runpy.run_path(str(Path(__file__).with_name("package-desktop.py")))["package"]
        with tempfile.TemporaryDirectory() as scratch:
            output = Path(scratch) / "dist" / "preview"
            for symbols in (output, output / "symbols", output.parent):
                with self.subTest(symbols=symbols):
                    with self.assertRaisesRegex(ValueError, "Keep the symbols directory apart from the output"):
                        package("linux-x86_64", Path(scratch) / "bin", output, symbols)
            self.assertFalse(output.parent.exists())


@unittest.skipUnless(
    sys.platform.startswith("linux") and all(shutil.which(tool) for tool in TOOLS),
    "requires Linux, a C compiler and GNU binutils",
)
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

    def test_without_a_symbols_directory_packaged_copies_are_only_stripped(self):
        original = self.compile("editor", "packaged", "-g")
        copy = self.work / "copy" / "editor"
        copy.parent.mkdir()
        shutil.copy2(original, copy)
        self.assertEqual(self.package["strip_linux"](None, (original, copy)), [])
        self.assertNotRegex(subprocess.run(["readelf", "--section-headers", "--wide", copy], check=True, capture_output=True, text=True).stdout, r"\s\.(symtab|debug_line)\s")
        self.assertFalse(self.symbols.exists())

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
