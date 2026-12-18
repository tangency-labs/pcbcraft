"""Published command shapes for fabrication profiles, paired with engine pinning tests."""
import json
from pathlib import Path
import unittest

from jsonschema import Draft202012Validator, FormatChecker


class FabricationProfileSchema(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        contracts = Path(__file__).resolve().parents[1] / 'docs/schemas/command-contracts.json'
        commands = json.loads(contracts.read_text())['commands']
        cls.set_schema = commands['pcb.set_fabrication_profile']['params']
        cls.pin_schema = commands['pcb.pin_fabrication_profile']['params']
        cls.validator = Draft202012Validator(cls.set_schema, format_checker=FormatChecker())
        cls.set_plain = Draft202012Validator(cls.set_schema)
        cls.pin_validator = Draft202012Validator(cls.pin_schema, format_checker=FormatChecker())
        cls.pin_plain = Draft202012Validator(cls.pin_schema)

    def test_command_content(self):
        profile = 'ab123456-1234-1234-1234-123456789abc'
        content = dict(format='pcbcraft-fabrication-profile/1', id=profile, name='Std 4L',
                       revision=1, version_date='2026-12-01', provenance={'document': 'Table'},
                       units={'length': 'nm', 'ratio': '1'}, constraints={})
        def valid(**changes):
            return self.validator.is_valid(dict(profile=profile, expected_revision=0,
                                                content={**content, **changes}))
        cases = Path(__file__).resolve().parents[1] / 'crates/engine/tests/fixtures/profile-via-capabilities.json'
        for expected, vias in json.loads(cases.read_text()):
            with self.subTest(vias=vias):
                self.assertEqual(valid(constraints={'via_capabilities': vias}), expected)
        self.assertTrue(valid(version_date='2024-02-29'))
        self.assertTrue(valid(constraints={'via_capabilities': {'microvia': {'supported': False}}}))
        self.assertTrue(valid(provenance={'document': 'Table', 'locator': 'https://example.invalid/a@b'}))
        for revision in (1, 1.0, json.loads('1e0')):
            self.assertTrue(valid(revision=revision))
        for change in [dict(name=' padded'), dict(name='   '), dict(fabricator='a\nb'),
                       dict(version_date='2025-02-29'), dict(version_date='1899-12-31'),
                       dict(version_date='2026-12-01\n'),
                       dict(provenance={'document': 'Table', 'locator': 'file:local'}),
                       dict(provenance={'document': 'Table', 'locator': 'FiLe:local'}),
                       dict(constraints={'via_capabilities': {'microvia': {'supported': True}}}),
                       dict(revision=1.1), dict(id=profile.replace('-', '')),
                       dict(constraints={'copper': {'unknown': 1}}),
                       dict(constraints={'copper': {'min_trace_width_nm': 100000.5}}),
                       dict(offered_stackups=[{'other': 1}]),
                       dict(offered_stackups=[dict(id=profile, name='A', setup={'layers': []})])]:
            with self.subTest(change=change):
                self.assertFalse(valid(**change))
        self.assertFalse(self.set_plain.is_valid(
            dict(profile=profile, expected_revision=0, content={**content, 'version_date': '2026-12-01\n'})))

    def test_offered_stackup_material_provenance(self):
        profile = 'ab123456-1234-1234-1234-123456789abc'
        l1 = '11111111-1111-1111-1111-111111111111'
        l2 = '22222222-2222-2222-2222-222222222222'
        d1 = '33333333-3333-3333-3333-333333333333'
        st = '44444444-4444-4444-4444-444444444444'
        os_id = '55555555-5555-5555-5555-555555555555'
        mat_id = '66666666-6666-6666-6666-666666666666'

        def make_params(material_source, tg_source=None):
            mat = dict(id=mat_id, revision=1, name='FR-4 Core', source=material_source)
            if tg_source is not None:
                mat['tg'] = [dict(temperature_milli_c=170000, method='dsc', basis='typical', source=tg_source)]
            setup = dict(
                layers=[dict(id=l1, name='F.Cu', purpose='copper', side='front'),
                        dict(id=l2, name='B.Cu', purpose='copper', side='back')],
                materials=[mat],
                stackup=dict(id=st, strata=[
                    dict(kind='copper', layer=l1),
                    dict(kind='dielectric', id=d1),
                    dict(kind='copper', layer=l2),
                ]),
            )
            content = dict(
                format='pcbcraft-fabrication-profile/1', id=profile, name='Std 2L',
                revision=1, version_date='2026-12-01', provenance={'document': 'Table'},
                units={'length': 'nm', 'ratio': '1'}, constraints={},
                offered_stackups=[dict(id=os_id, name='Std 2L', setup=setup)],
            )
            return dict(profile=profile, expected_revision=0, content=content)

        ok = {'document': 'FR-4 Datasheet', 'locator': 'https://example.invalid/fr4'}
        self.assertTrue(self.validator.is_valid(make_params(ok, ok)))
        for bad_locator in ('file:///etc/passwd', '/etc/passwd', 'https://user:pass@example.invalid/fr4'):
            bad = {'document': 'FR-4 Datasheet', 'locator': bad_locator}
            with self.subTest(scope='material', locator=bad_locator):
                self.assertFalse(self.validator.is_valid(make_params(bad, ok)))
            with self.subTest(scope='report', locator=bad_locator):
                self.assertFalse(self.validator.is_valid(make_params(ok, bad)))
        self.assertFalse(self.validator.is_valid(make_params({'document': ' padded'}, ok)))
        self.assertFalse(self.validator.is_valid(make_params(ok, {'document': 'Tg', 'revision': 'rev\n1'})))

    def test_pin_digest_trailing_newline(self):
        board = 'cd123456-1234-1234-1234-123456789abc'
        profile = 'ab123456-1234-1234-1234-123456789abc'
        good = 'a' * 64
        self.assertTrue(self.pin_validator.is_valid(
            dict(board=board, expected_revision=0, pin=dict(profile=profile, revision=1, digest=good))))
        for bad in (good + '\n', 'A' * 64, 'a' * 63):
            params = dict(board=board, expected_revision=0, pin=dict(profile=profile, revision=1, digest=bad))
            with self.subTest(digest=bad):
                self.assertFalse(self.pin_validator.is_valid(params))
                self.assertFalse(self.pin_plain.is_valid(params))


if __name__ == '__main__':
    unittest.main()
