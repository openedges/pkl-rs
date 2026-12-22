#!/usr/bin/env python3
"""Separate cycle oracle class-initialization investigation; not compatibility."""
import argparse
import json
import os
from pathlib import Path
import benchmark
import m2_class_lifecycle as lifecycle

import m2_manifest as contract
import m2_language
import oracle

ROOT = contract.ROOT


def execute(output):
    metadata = oracle.ensure_oracle(ROOT)
    output.mkdir(parents=True, exist_ok=False)
    sources = ['tools/m2_cycle.py', 'tools/java/M2CycleProbe.java', 'tools/java/M2LanguageProbe.java',
               'tools/m2_language.py', 'tools/m2_manifest.py', 'tools/m2_generate.py', 'tools/oracle.py', 'oracle.lock.json',
               'references.lock', 'tests/fixtures/m2/error-cycle.pkl',
               'tools/m2_class_lifecycle.py', 'tools/benchmark.py', 'tools/java/M2ClassLifecycleProbe.java',
               'compatibility/m2-class-lifecycle/super-mutual.pkl',
               'compatibility/m2-class-lifecycle/super-mutual.expressions',
               'external/pkl/pkl-core/src/main/java/org/pkl/core/runtime/VmStackOverflowException.java',
               'external/pkl/pkl-core/src/main/java/org/pkl/core/ast/PklRootNode.java']
    hashes = {path: oracle.sha256(ROOT / path) for path in sources}
    for path in hashes:
        destination = output / 'sources' / path
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes((ROOT / path).read_bytes())
    classes = output / 'classes'
    classes.mkdir()
    (output / 'oracle.json').write_bytes(contract.encoded(metadata))
    javac = Path(metadata['java']).with_name('javac')
    compiled = m2_language.capture([str(javac), '-cp', metadata['artifact'], '-d', str(classes),
            str(ROOT / 'tools/java/M2LanguageProbe.java'), str(ROOT / 'tools/java/M2CycleProbe.java'),
            str(ROOT / 'tools/java/M2ClassLifecycleProbe.java')],
            output, 'javac', metadata['environment'])
    if compiled['exit_code'] != 0:
        raise ValueError('diagnostic helper compile failed')
    base = list(metadata['command'][:-1])
    base[-1] += os.pathsep + str(classes)
    results = []
    stable = {}
    valid = True
    for variant in ('cold', 'preinitialize', 'interpreted', 'class-default', 'class-interpreted'):
        interpreted = variant.endswith('interpreted')
        samples = set()
        for repeat in range(5):
            directory = output / f'{variant}-{repeat}'
            if variant.startswith('class-'):
                source = ROOT / lifecycle.FIXTURES / 'super-mutual.pkl'
                queries = source.with_suffix('.expressions')
                command = lifecycle.java_command(metadata, classes, 4 if interpreted else 3)
                process = benchmark.capture([*command, str(source), str(queries), str(directory)],
                                            ROOT, metadata['environment'], directory, timeout=30)
                observed = lifecycle.observe_process(directory, process, queries.read_text().splitlines())
                completed = (observed['status'] == 'executed' and
                             [c['status'] for c in observed['calls']] == ['oracle-error', 'success', 'success']
                             and (directory / '0.error-class.bin').read_bytes() == b'org.pkl.core.PklBugException')
            else:
                directory.mkdir()
                main = 'M2CycleProbe' if variant == 'preinitialize' else 'M2LanguageProbe'
                options = oracle.M2_STACK_OPTIONS if interpreted else ()
                process = m2_language.capture([base[0], *options, *base[1:],
                        '-Dpkl.m2.outcome=' + str(directory / 'java.outcome.bin'), main,
                        str(ROOT / 'tests/fixtures/m2/error-cycle.pkl'), 'result'],
                        directory, 'java', metadata['environment'])
                outcome = directory / 'java.outcome.bin'
                completed = (process['exit_code'] == 1 and not process['timed_out'] and outcome.is_file()
                             and outcome.read_bytes() == b'pkl-exception\torg.pkl.core.PklException\n'
                             and not (directory / 'java.stdout.bin').read_bytes()
                             and bool((directory / 'java.stderr.bin').read_bytes()))
            raw = {file.name: file.read_bytes() for file in directory.glob('*.bin')}
            samples.add((process['exit_code'], frozenset(raw.items())))
            results.append(dict(variant=variant, repeat=repeat, process=process, completed=completed,
                                channels={name: contract.digest(data) for name, data in raw.items()}))
            if interpreted and not completed:
                valid = False
        stable[variant] = len(samples) == 1
    report = dict(scope='Java-only diagnostic repeatability. No language or class compatibility credit.',
            execution_conditions=dict(cold='Pinned JVM defaults', preinitialize='Preload VmStackOverflowException',
                    interpreted=list(oracle.M2_STACK_OPTIONS)),
            oracle=metadata, sources=hashes, results=results,
            source_stability=all(oracle.sha256(ROOT / path) == value for path, value in hashes.items()),
            within_variant_raw_stability=stable,
            interpreted_repeatable=valid and stable['interpreted'] and stable['class-interpreted'])
    report['evidence_sha256'] = {str(path.relative_to(output)): oracle.sha256(path)
            for path in sorted(output.rglob('*')) if path.is_file()}
    (output / 'report.json').write_bytes(contract.encoded(report))
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    report = execute(args.output.resolve())
    print(json.dumps(report['within_variant_raw_stability'], sort_keys=True))
    if not report['interpreted_repeatable'] or not report['source_stability']:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
