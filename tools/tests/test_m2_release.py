"""Policy checks on top of the two existing raw evidence verifiers."""
from pathlib import Path
import shutil
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import local_verify
import m2_class_lifecycle as lifecycle
import m2_manifest
import m2_release as release


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)

    def test_release_runs_both_full_inventories_without_benchmarks(self):
        steps = local_verify.build_suite_steps('m2-release', python_exe='python3', out_root=self.directory)
        self.assertEqual([s.command[1] for s in steps],
                         ['tools/m2_language.py', 'tools/m2_class_lifecycle.py', 'tools/m2_release.py'])
        self.assertNotIn('--adapter', steps[0].command)
        self.assertIn('upstream-original-modules-v1', steps[0].command)
        self.assertEqual(steps[2].command[2:], ['--language', steps[0].command[3], '--classes', steps[1].command[3]])

    def test_keyword_exceptions_are_exact_and_do_not_override_failures(self):
        manifest = m2_manifest.load(m2_manifest.MANIFEST)
        rows = [{'id': r['id'], 'status': 'pass'} for r in manifest['cases'] if r['required']]
        for word in ('true', 'false', 'null'):
            name = f'token-stage97-{word}-identifier-classes'
            row = next(r for r in rows if r['id'] == name)
            row['status'] = 'oracle-error'
            folder = self.directory / 'cases' / name
            folder.mkdir(parents=True)
            shutil.copyfile(lifecycle.ROOT / 'tests/fixtures/m2' / (name + '.pkl'), folder / 'input.pkl')
            (folder / 'java.outcome.bin').write_bytes(b'pkl-exception\torg.pkl.core.PklBugException\n')
            for side in ('java', 'rust'):
                row[side] = dict(command=['probe', 'result'], exit_code=1, timed_out=False)
                (folder / f'{side}.stdout.bin').write_bytes(b'')
                (folder / f'{side}.stderr.bin').write_bytes(release.BANNER)
        report = dict(schema_version=8, source_profile=None, inventory_counts=manifest['counts'],
                      module_eval={'workspace_profile': 'upstream-original-modules-v1'},
                      selected_count=len(rows), results=rows, metamorphic_results=[{'status': 'pass'}],
                      full_gate_failures=m2_manifest.full_gate_failures(manifest, rows))
        for key in ('candidate', 'module_candidate', 'classpath_candidate'):
            report[key] = {'source_binding': 'recorded-build'}
        release.check_language(report, self.directory)
        for obj, key, bad in [(report, 'selected_count', len(rows) - 1), (report, 'schema_version', 7),
                              (report['module_candidate'], 'source_binding', 'external'),
                              (report['metamorphic_results'][0], 'status', 'mismatch'),
                              (report, 'full_gate_failures', report['full_gate_failures'] + ['missing']),
                              (row['rust'], 'timed_out', True), (row['java'], 'exit_code', 0),
                              (row, 'status', 'pass'), (rows[0], 'status', 'mismatch')]:
            with self.subTest(key=key, bad=bad):
                old, obj[key] = obj[key], bad
                with self.assertRaises(ValueError):
                    release.check_language(report, self.directory)
                obj[key] = old
        (folder / 'rust.stderr.bin').write_bytes(release.BANNER + b'\n')
        with self.assertRaises(ValueError):
            release.check_language(report, self.directory)

    def test_only_initial_mutual_failure_is_eligible_and_recovery_is_required(self):
        root = self.directory / 'sources' / lifecycle.FIXTURES
        root.mkdir(parents=True)
        source = root / 'super-mutual.pkl'
        shutil.copyfile(lifecycle.ROOT / lifecycle.FIXTURES / source.name, source)
        cases = []
        for repeat in range(2):
            folder = self.directory / str(repeat) / 'java'
            folder.mkdir(parents=True)
            (folder / '0.status.bin').write_bytes(b'oracle-error\n')
            (folder / '0.error-class.bin').write_bytes(b'org.pkl.core.PklBugException')
            shutil.copyfile(lifecycle.ROOT / 'tests/fixtures/m2-class-lifecycle-0332/super-mutual.stderr.bin',
                            folder / '0.stderr.bin')
            for index in (1, 2):
                (folder / f'{index}.stdout.bin').write_bytes(b'true')
            calls = [dict(status='mismatch' if i == 0 else 'pass', expression=name, raw_equal=True)
                     for i, name in enumerate(('isA', 'isB', 'isA'))]
            cases.append(dict(id='super-mutual', repetition=repeat, directory=str(repeat),
                              java=dict(command=[str(source), 'expressions', 'out']),
                              observations=dict(comparisons=calls)))
        cases.append(dict(id='other', observations=dict(comparisons=[dict(status='pass', raw_equal=True)] * 2776)))
        report = dict(schema=4, languages=['java', 'rust'], cases=cases, output_directory=self.directory)
        self.assertEqual(release.check_classes(report, self.directory), 2782)
        for obj, key, bad in [(cases[1], 'repetition', 0), (calls[0], 'raw_equal', False),
                              (calls[1], 'status', 'mismatch'), (report, 'languages', ['java'])]:
            with self.subTest(key=key):
                old, obj[key] = obj[key], bad
                with self.assertRaises(ValueError):
                    release.check_classes(report, self.directory)
                obj[key] = old
        (folder / '2.stdout.bin').write_bytes(b'false')
        with self.assertRaises(ValueError):
            release.check_classes(report, self.directory)

    def test_stale_sources_cannot_qualify(self):
        with self.assertRaisesRegex(ValueError, 'stale source'):
            release.check_sources({'Cargo.lock': 'old'}, ['Cargo.lock'])
        with self.assertRaisesRegex(ValueError, 'inventory'):
            release.check_sources({}, ['Cargo.lock'])
