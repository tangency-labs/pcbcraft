"""Exercise the isolation and exact-source patch boundaries without a GPU."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

SPEC = importlib.util.spec_from_file_location('pane', Path(__file__).with_name('embedding-pane.py'))
pane = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(pane)


class PaneTests(unittest.TestCase):
    def test_preparation_keeps_original_source_and_records_runtime_adaptations(self):
        def fake_prepare(source, output):
            output.mkdir()
            (output / 'Cargo.toml').write_text(pane.probe.manifest())
            (output / 'preparation.json').write_text(json.dumps({'adaptations': []}))
            package = output / 'crates/craft-embed/src'
            package.mkdir(parents=True)
            (package / 'host.rs').write_text('    pub fn is_connected(&self) -> bool {')
            (package / 'channel.rs').write_text('        let reader = ours.try_clone()?;')
            (package / 'app.rs').write_text('    let mut options = eframe::NativeOptions::default();')
            examples = package.parent / 'examples'
            examples.mkdir()
            (examples / 'mock-cad.rs').write_text('    if let Err(e) = craft_embed::app::run(app, partner) {')
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'original'
            source.mkdir()
            original = source / 'untouched.rs'
            original.write_text('original source')
            output = Path(directory) / 'experiment'
            with mock.patch.object(pane.probe, 'prepare', side_effect=fake_prepare):
                pane.prepare(source, output)
            self.assertEqual(original.read_text(), 'original source')
            self.assertEqual((output / '.pcbcraft-pane-experiment').read_text().strip(), pane.MARKER)
            self.assertIn('set_write_timeout', (output / 'crates/craft-embed/src/channel.rs').read_text())
            self.assertIn('child_pid', (output / 'crates/craft-embed/src/host.rs').read_text())
            record = json.loads((output / 'preparation.json').read_text())
            self.assertIn('pane-host/src/main.rs', record['adapted_files_sha256'])
            self.assertIn('pane-host/src/bin/pcbcraft-embed-guest.rs', record['adapted_files_sha256'])
            self.assertIn('PCBCRAFT_EMBED_GUEST', (output / 'crates/craft-embed/examples/mock-cad.rs').read_text())
            cache = output / 'target'
            cache.mkdir()
            (cache / 'generated.rs').write_text('build output, not retained source')
            self.assertNotIn('target/generated.rs', pane.source_hashes(output))
            self.assertTrue(any('Vulkan' in adaptation for adaptation in record['adaptations']))

    def test_unexpected_patch_anchor_refuses_to_modify_source(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / 'host.rs'
            source.write_text('changed upstream source')
            with self.assertRaisesRegex(ValueError, 'expected one patch anchor'):
                pane.replace_once(source, 'missing anchor', 'replacement')
            self.assertEqual(source.read_text(), 'changed upstream source')


if __name__ == '__main__':
    unittest.main()
