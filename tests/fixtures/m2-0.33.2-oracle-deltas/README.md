# Pkl 0.33.2 Java oracle deltas

Captured locally on 2026-12-19 with the JVM options and Maven jar in [oracle.lock.json](../../../oracle.lock.json), SHA-256 `dc821a7c7fbc1be62a31f92267f6a89674ee9e02a818d3b85dc5f46052f33991`. See the [checkpoint](../../../reports/m7/pkl-0.33.2.md) for the host, runtime, source revision and broader verification.

Each directory mirrors the original suite in the parent directory. Historical inputs and previous captures remain intact. These rows compare directly against the new Java bytes. The Rust fixture reader still projects known version strings and line numbers for older captures.

- Shell, semver and YAML parser cases use the original `uri.txt`, `module.pkl` and `expression.txt` with power assertions on and off.
- Base metadata, reflection, plist and YAML renderer cases use the original URI, module and row expression. Each selected expression ran in a fresh preconfigured evaluator with power assertions off, empty external properties and environment, color disabled and no module cache directory. The oracle records `evaluateExpressionString` output or the exception message and logger fields. Repeated comparisons share the same captured expectation.
- Pair frames use the retained [DiagnosticsOracle.java](../m2-pair-supertype-api/DiagnosticsOracle.java) with the complete original input directory. Both frame transformers and both rounds retain their own rows.
- The [union predicate probe](m2-literal-union-predicate/UnionPredicateProbe.java) exercises the ordered `VmType.UnionType` equality check used by `VmListingOrMapping.isValueTypeKnownSubtypeOf`. The original 16 pairs ran in two fresh JVMs. The adapted Java helper is included with the captures.
- Literal union diagnostics use the original URI and workspace module, calling each original expression in order on one evaluator per repetition. Both repetitions produced identical changed channels. The UTF-16BE bytes preserve isolated surrogates. The UTF-8 files contain Java's replacement bytes.
- List flatMap, Set flatMap and flatten, and String glob errors use each original `module.pkl`, `uri.txt` and `queries.tsv`. Two source-file launches of the [collection helper](../m2-typed-property-oracle/provenance/original/prep/CollectionEveryOracle.java) used plain TSV expressions, disabled power assertions and the call at line 102. Seven changed rows matched across launches. They remain foreign errors and receive no normal evaluation credit.
- The six token boundary and identifier class probes with quoted local `true`, `false` or `null` use the original module, URI and query table. Two independent evaluations with power assertions off produced the same `PklBugException` and zero logger events. The replay verifies the complete error channels and preserves the oracle-error status.

For the December 19 capture, the input set consists of the selected inputs above, both literal expression sequences, and the full Pair input tree, both Java helpers and the five collection and string TSV suites, and the six token suites. The output set contains every file here except this README. For each set, hash the concatenation of UTF-8 lines containing the lowercase SHA-256, two spaces, the relative POSIX path and LF, ordered by path. Input paths start at `tests/fixtures` and output paths at this directory.

| Set | Files | SHA-256 |
| --- | ---: | --- |
| Inputs | 199 | `1d20b4cedd2364399348ca19c4e9338b9e71cdd45759e648d104640afc8fdb8a` |
| Outputs | 894 | `f6e40e8fc1a3b491a1d129a47e51789ea3a8b1fc0e50edabb8794bfed2587cc7` |

## Protobuf Java04 supplement, December 23

`m2-protobuf-java04-full/` contains 14 internal-error captures and four
incomplete executions from the original module, URI, expression and
registries under `../m2-protobuf-java04-full/`. Each input ran in a
separate JVM with both power-assertion modes. The archived
`M2PowerAssertionOracle.java` from [Stage 145](../../../reports/m2/stage145-protobuf-gc/README.md)
was compiled against the same pinned JAR. The capture used macOS 27.3
arm64, Temurin 21.0.13.1+2 and `-Xint -Xss2m -XX:MaxJavaStackTraceDepth=1024`.
The process-only rows store stdout and stderr from Java exit 1.
The 284 files have aggregate SHA-256
`8493ed5e04e755ba91b876cd3c05ccb7aa88a2290c1c968bf41b0b9d8d590076`
using the same digest format with paths relative to this supplement's
`m2-protobuf-java04-full/` directory. Order the paths by component, as in
`sorted(Path(root).rglob("*.bin"))`, so `events/` precedes `events.count.bin`.
