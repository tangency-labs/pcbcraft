"""The published Basic components bodies are exactly what their generator writes."""

import json
import runpy
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MODELS = ROOT / "libraries/basic-components/models"


class PassiveModelTests(unittest.TestCase):
    def test_published_records_and_assets_match_the_generator(self):
        """Projects pin these bytes, so an edited recipe must not change a published revision."""
        generator = runpy.run_path(str(ROOT / "scripts/generate-passive-models.py"))
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            generator["generate"](out)
            written = {path.relative_to(out).as_posix(): path.read_bytes() for path in out.rglob("*") if path.is_file()}
        records = [json.loads(data) for name, data in written.items() if name.endswith(".json")]
        for record in records:
            name = f"{record['id']}.json"
            self.assertEqual(json.loads((MODELS / name).read_text(encoding="utf-8")), record, name)
            asset = f"assets/{record['geometry']['sha256']}.step"
            self.assertEqual((MODELS / asset).read_bytes(), written[asset], name)
            written[asset].decode("ascii")
        self.assertEqual(len(records), 15)


if __name__ == "__main__":
    unittest.main()
