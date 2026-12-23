#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Check the 0.33.2 release decision without changing either strict M2 verdict."""
import argparse
import json
from pathlib import Path
import sys

import m2_class_lifecycle as lifecycle
import m2_language as language
import oracle

KEYWORDS = {
    'true': 'c7a4690e7d46dfc04390aa1d627dde846d884e687ae63ac617bddaa2d57faaa3',
    'false': '4f56b735e43dccb6884cac2d608746cdb05e2b47faf8e283f2af98364d6b9d64',
    'null': '3b185f37222362aa8dfd4f18547cebb895912cf879cc0e5ecaa7462354aa112c',
}
BUG = b'org.pkl.core.PklBugException'
BANNER = b'An unexpected error has occurred. Would you mind filing a bug report?'


def check_sources(recorded, paths):
    if set(recorded) != set(paths):
        raise ValueError('current sources differ from the captured inventory')
    for path, digest in recorded.items():
        if oracle.sha256(language.ROOT / path) != digest:
            raise ValueError('stale source: ' + path)


def check_language(report, directory):
    if (report['schema_version'] != 8 or report['source_profile'] is not None
            or report['module_eval']['workspace_profile'] != 'upstream-original-modules-v1'
            or any(report[key]['source_binding'] != 'recorded-build'
                   for key in ('candidate', 'module_candidate', 'classpath_candidate'))):
        raise ValueError('expected full interpreter capture with recorded builds')
    manifest = language.contract.load(language.contract.MANIFEST)
    if (report['inventory_counts'] != manifest['counts']
            or report['selected_count'] != manifest['counts']['cases_by_execution']['ready']
            or report['selected_count'] < 4720 or not report['metamorphic_results']
            or any(row['status'] != 'pass' for row in report['metamorphic_results'])):
        raise ValueError('incomplete language inventory or failed relation')

    failures = []
    errors = {r['id']: r for r in report['results'] if r['status'] != 'pass'}
    for word, digest in KEYWORDS.items():
        name = f'token-stage97-{word}-identifier-classes'
        row = errors.pop(name, None)
        folder = directory / 'cases' / name
        if (not row or row['status'] != 'oracle-error' or oracle.sha256(folder / 'input.pkl') != digest
                or (folder / 'java.outcome.bin').read_bytes() != b'pkl-exception\t' + BUG + b'\n'):
            raise ValueError('unexpected keyword observation: ' + name)
        for side in ('java', 'rust'):
            process = row[side]
            if (process['timed_out'] or process['exit_code'] != 1 or process['command'][-1] != 'result'
                    or (folder / f'{side}.stdout.bin').read_bytes()
                    or (folder / f'{side}.stderr.bin').read_bytes() != BANNER):
                raise ValueError(f'changed {side} keyword result: {name}')
        failures.extend(['required case incomplete: ' + name,
                         'requirement execution incomplete: language_token:pkl-parser/src/main/java/org/pkl/parser/Token.java:' + word.upper()])
    if errors or sorted(report['full_gate_failures']) != sorted(failures):
        raise ValueError('unexpected language failure or missing requirement')


def check_classes(report, directory):
    if report['schema'] != 4 or report['languages'] != ['java', 'rust']:
        raise ValueError('expected paired interpreter lifecycle evidence')
    expected = (language.ROOT / 'tests/fixtures/m2-class-lifecycle-0332/super-mutual.stderr.bin').read_bytes()
    mutual = []
    total = 0
    for row in report['cases']:
        calls = row['observations']['comparisons']
        total += len(calls)
        if not calls or not all(c['raw_equal'] for c in calls):
            raise ValueError('unexecuted or different class call: ' + row['id'])
        if row['id'] == 'super-mutual':
            mutual.append(row['repetition'])
            source = Path('sources') / lifecycle.FIXTURES / 'super-mutual.pkl'
            folder = directory / row['directory'] / 'java'
            if (Path(row['java']['command'][-3]) != Path(report['output_directory']) / source
                    or oracle.sha256(directory / source)
                    != '7d070113e231f599d3cfe8a0a530c2526be61bb48f6a2471fa43226d557206f4'
                    or [c['expression'] for c in calls] != ['isA', 'isB', 'isA']
                    or calls[0]['status'] != 'mismatch'
                    or (folder / '0.status.bin').read_bytes() != b'oracle-error\n'
                    or (folder / '0.error-class.bin').read_bytes() != BUG
                    or (folder / '0.stderr.bin').read_bytes() != expected
                    or any((folder / f'{i}.stdout.bin').read_bytes() != b'true' for i in (1, 2))):
                raise ValueError('changed mutual inheritance error or recovery')
            calls = calls[1:]
        if any(c['status'] != 'pass' for c in calls):
            raise ValueError('unexpected class failure: ' + row['id'])
    if mutual != [0, 1] or total < 2782:
        raise ValueError('incomplete class lifecycle coverage')
    return total


def verify(language_dir, class_dir):
    lang = language.check_report(language_dir)
    classes = lifecycle.check_report(class_dir)
    if (lang['oracle'] != classes['oracle'] or lang['oracle']['version'] != '0.33.2'
            or not lang['oracle']['exact_jdk_lock_match']):
        raise ValueError('both inventories must use the pinned 0.33.2 oracle')
    check_language(lang, language_dir)
    total = check_classes(classes, class_dir)
    check_sources(lang['source_sha256'], language.source_paths())
    check_sources({r['path']: r['sha256'] for r in classes['sources']},
                  (p.relative_to(lifecycle.ROOT).as_posix() for p in lifecycle.source_paths()))
    return {
        'decision': 'eligible-with-recorded-java-errors',
        'strict_compatibility': False,
        'language': lang['status_counts'],
        'full_gate_failures': lang['full_gate_failures'],
        'class_lifecycle': {'pass': total - 2, 'mismatch': 2, 'raw_equal': total,
                            'oracle_errors': ['super-mutual/0/isA[0]', 'super-mutual/1/isA[0]']},
        'unmapped': lang['inventory_counts']['cases_by_execution'].get('unmapped', 0),
        'unexecuted_groups': classes['unexecuted_groups'],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--language', required=True, type=Path)
    parser.add_argument('--classes', required=True, type=Path)
    args = parser.parse_args()
    try:
        result = verify(args.language.resolve(), args.classes.resolve())
    except (OSError, ValueError, KeyError, TypeError, IndexError) as error:
        print(f'M2 release check failed: {error}', file=sys.stderr)
        return 1
    print(json.dumps(result, indent=2))
    return 0


if __name__ == '__main__':
    sys.exit(main())
