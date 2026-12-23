# Project Intent

## Purpose

Reimplement Pkl **0.33.2** in Rust so that existing Pkl programs and integrations preserve their observable behavior. Aim for substantially faster execution and lower peak memory than Java on each workload. Deliver native Rust, WebAssembly, and Node.js N-API products built on one evaluation engine.

This document defines the project's durable goals and scope. [PLAN.md](PLAN.md) contains the milestone overview, implementation order, and milestone gates in Korean; [TESTING.md](TESTING.md) defines the verification contract; [docs/development-history.md](docs/development-history.md) preserves the chronological M0–M7 engineering history and recorded checkpoints; and [docs/architecture.md](docs/architecture.md) describes the design.

Current release readiness and remaining platform verification gaps are tracked in [CHANGELOG.md](CHANGELOG.md) and [docs/development-history.md](docs/development-history.md). Local verification milestones remain distinct from hosted cross-platform release certification until all release criteria below are satisfied.

## Reference Baseline

The compatibility authority is the Java implementation and sources of Pkl 0.33.2. Use the exact revisions recorded in [references.lock](references.lock) and the submodule gitlinks.

| Reference | Revision | Role |
| --- | --- | --- |
| `external/pkl` | `450a4112bc7b862c2b39535b5ba77e2852c48bbc` | Language, standard library, diagnostics, tools, public APIs, and upstream tests |
| `external/pkl-pantry` | `04f639691ed27f59237adee84a60315a5f185f62` | Real packages, examples, and integration test inputs |
| `../pkl-rs.rev1` | Local reference material | Prior implementation ideas, test inputs, and regression reproductions |

Pantry pinning establishes the corpus inputs; Java execution outcomes and remaining limitations are recorded in the [M0 evidence report](reports/m0/README.md). Earlier Rust implementations and their passing test records are not evidence that this project is compatible. Reused code and tests require verification against the pinned baseline.

Pin the Java executable artifacts and execution configuration before generating reference results or performance baselines. Later upstream releases do not silently change this project's target.

## Required Outcomes

### Behavioral and Byte Compatibility

For identical inputs and environments, preserve all externally observable behavior covered by Pkl 0.33.2:

- Language evaluation, types, standard library behavior, member order, and lazy evaluation order.
- Raw stdout and stderr, exit codes, generated file paths, and generated file bytes.
- Error text, whitespace, source locations, underlines, call frames, hints, and the first reported error.
- CLI arguments and defaults, REPL state, server protocol, callbacks, and public API behavior.
- Evaluation lifecycle, including cancellation, timeouts, errors, and closure.

Inputs include paths, locale, time zone, terminal configuration, environment variables, resources, and network responses. Control these through the execution environment. Do not erase differences through trimming, sorting, reserialization, or partial error comparisons.

Some protocol fields vary by design, such as randomly allocated evaluator IDs. Codec tests with supplied fixed IDs must compare complete bytes. Actual session tests verify ID issuance and reference consistency alongside result payloads; they do not establish byte equality of independently generated IDs. Such contracts must be explicit and must not mask deterministic mismatches.

### Performance and Memory

Performance and memory are optimization goals. From 0.33.2 onward, neither measurement determines release eligibility. Keep the following targets for the benchmark audit. Report speedups and memory savings per workload against both the applicable reference and the previous Rust build so that regressions remain visible.

```text
Rust execution time / Pkl 0.33.2 reference execution time <= 1.00
Rust peak RSS / Pkl 0.33.2 reference peak RSS <= 1.00
```

Define and fix workloads, measurement boundaries, environments, and uncertainty handling before assessing results. Include cold startup, sufficiently warmed-up persistent evaluation, large inputs, failure paths, and long-running sessions.

**Official Apple Pkl 0.33.2 `native-image` Primary CLI/Server/`pkldoc` Baseline (updated 2026-12-19 from 0.33.1):**
- **All 15 CLI, server, and `pkldoc` workloads** (`cold-cli` and `steady-server`: Core 6 cold CLI, `reflection-stdlib:cold-cli`, `renderers-files`, `renderers-binary`, `packages-http-warm`, `packages-http-cold`, `repl-session`, `server-session:steady-server`, `formatter-large`, and `pkldoc-single-package`) carry **pinned Official Apple Pkl 0.33.2 `native-image`** (`pkl` and `pkldoc`, pinned by URL, exact byte size, and SHA-256 in `oracle.lock.json`) as their **primary strict `<= 1.00x` execution time and `<= 1.00x` `os.wait4` peak RSS gate**, verified 100% raw-byte before timing. Live pinned JVM (Eclipse Adoptium Temurin `21.0.13.1+2-LTS`) and archived M0 GraalVM CE `25.0.1` remain recorded separately for full provenance. For `repl-session`, official native-image `pkl repl` resolves `user.home` via JLine and may emit benign JLine history log lines on stderr; those lines are recorded verbatim while Rust `pkl repl` remains strictly required to emit `0` bytes on stderr and match stdout raw bytes 100%.
- **All 19 Embedded API (`persistent` / `fresh-evaluator`, 13) and JS/Wasm (`napi`, `wasm-node`, `wasm-browser`, 6) workloads**: Official Apple `native-image` ships CLI executables only (`pkl`, `pkldoc`) and has no embeddable Java/JS/Wasm API. Accordingly, these 19 workloads remain measured against the pinned JVM (Temurin `21.0.13.1+2-LTS`, plus archived M0 GraalVM CE `25.0.1` cross-check for Core 6, plus the `2026-11-22` browser Wasm contract below).

Measure the complete applicable product boundary, including Node value conversion and the Host process for Wasm. Native Rust (`pkl`, `pkldoc`, Rust API), `@openedges/pkl-napi` (Node.js), and `@openedges/pkl-wasm` on Node.js target both `execution time <= 1.00x` and full-process `peak RSS <= 1.00x` against their required baseline on every required workload.

**Explicit Browser `@openedges/pkl-wasm` Target Contract (2026-11-22):** Real multi-process browser engines (Chromium, WebKit, Firefox) carry an irreducible 760–1,180 MiB multi-process shell baseline (`browser_main`, renderers, network/storage utilities, GPU/zygote) even for an empty page, exceeding a ~210–300 MiB JVM regardless of Wasm allocation. Accordingly, for **browser `@openedges/pkl-wasm`** workloads only:
- **Execution time**: `<= 1.00x` Java for Chromium (V8) and WebKit (JavaScriptCore), and `<= 1.00x` Java for Firefox (SpiderMonkey) `eval-text`. Only Firefox `typed-conversion` carries an explicit SpiderMonkey boundary exception (`<= 1.50x`, recorded in `benchmarks/m7_workloads.json`); functional raw-byte parity remains strictly required across all browsers.
- **Memory**: Gated on Wasm linear memory (`<= 0.15x` Java peak RSS), JS heap used (`<= 64 MiB` where exposed by the browser), and compressed `.wasm` binary size (`<= 2.50 MiB` gzip-9), while full multi-process browser-tree RSS and per-role RSS decompositions continue to be measured and reported verbatim for transparency.

Do not conceal a required workload's regression through averages or quietly relax a target for one platform.

### Shared Products

Native Rust, Wasm, and N-API must share language semantics, the value model, diagnostics, and renderers. Platform adapters provide capabilities through a Host interface rather than independent evaluators.

Wasm hosts supply facilities such as virtual filesystems and asynchronous resource loaders. Specify the capabilities needed by each API and test. A missing Host capability remains an explicit limitation or unexecuted requirement; it cannot become a silent skip or a claim of full compatibility. Test real browser and Node execution as well as compilation.

Preserve integers and bytes without loss across API boundaries. Implement the same lifecycle contracts for suspension, resumption, cancellation, timeout, and close across supported targets.

## Product Scope

The current release target covers the 0.33.2 language, standard library, output, CLI, tooling, and Rust/Wasm/N-API product surface, not only source evaluation.

| Area | Required scope |
| --- | --- |
| Language | Parser, name resolution, lazy evaluation, objects, amendments, inheritance, closures, types, constraints, generics (including generic methods and `This` self types), generators, and reflection |
| Standard library | All 25 pinned `pkl:` modules and 588 external builtins, including `pkl:net`, `pkl:syntax`, and `pkl:ref` `Reference<Domain, Type>` behavior |
| Output | Every upstream renderer and binary encoding, converters, output ordering, `output.bytes`, and `output.files` |
| Modules and resources | Imports, reads, globs, URI handling, files, HTTP, module paths, and external readers |
| Projects and packages | Project configuration, evaluator settings, dependency resolution, lockfiles, checksums, caches, package creation, and retrieval |
| CLI | All 0.33.2 commands, options, defaults, help text, CPU profiling flags, completion, diagnostics, and exit behavior |
| Interactive and server use | REPL sessions, server protocol, callbacks, request handling, and evaluator lifecycles |
| Developer tools | Formatter, Pkl tests and reporters, and documentation generation (`pkldoc`) |
| Embedding | Native Rust evaluator API, and Wasm and N-API bindings |

**Explicit scope exclusions (2026-11-20):** Java/Kotlin code generation (`pkl-codegen-java`, `pkl-codegen-kotlin`) and a JVM public API compatibility adapter preserving existing Java/Kotlin public APIs are explicitly excluded from the required product scope and release criteria. Upstream `java_api`, `kotlin_api`, and code-generation entries recorded in `compatibility/inventory.json` and `compatibility/corpus.json` remain reference census data only, not required implementation deliverables.

Use inventories derived from the pinned sources to enumerate this scope. In particular, implement generic methods, `This` self types, abstract method enforcement (and removal of abstract properties), `pkl:net` and `pkl:syntax`, `pkl:ref` abstract `Domain` and raw collection subscripts, YAML leading-newline block indentation, local-package glob import analysis, multi-project packaging with `apiTests`, inferred `new` in `let`/method arguments, signed-zero hash bucket merging, `Map` duplicate overwrite and lazy collections, name resolution, multiline string continuation, HTTP custom headers and redirect response closure, resolved evaluator settings, external reader resolution, dependency notation, CPU profiler flags, and test reporter behavior. The 0.33.2 baseline also covers ASCII reflection URIs, archive allowlists and real paths, nested generator scope, constraint instrumentation, typed default caching, null-only maps, signed YAML integers, netrc macros, shell quoting, semantic version overflow and minor-version documentation links. Experimental features present in the chosen baseline remain in scope unless the project intent is explicitly changed.

## Engineering Constraints

- Production evaluation runs in Rust. Java serves as the compatibility oracle and performance reference; it is not a fallback evaluator.
- Share the engine and semantic components across products. Keep platform I/O behind the Host interface.
- Preserve upstream semantics when optimizing. Execution strategy, crate boundaries, and internal representations may evolve based on evidence.
- Treat the bytecode VM as a candidate to validate early, not as a proven route to warmed-up Java performance.
- Design source positions, numerical behavior, Java-compatible regular expressions, error ordering, and cyclic memory reclamation as core compatibility concerns.
- Keep reference sources and fixtures faithful to their pinned contents. Update gitlinks, locks, documentation, and verification criteria together when deliberately changing the baseline.

## Evidence and Completion

Build a systematic suite covering upstream cases, standard library inventories, Pantry packages, prior regression inputs, Java differential execution, protocol and API behavior, target environments, generated cases, and long-running memory behavior. The test tooling must detect missing inputs, expected results, runners, and execution coverage.

Generate reference results from the pinned Java oracle and preserve their provenance. Add minimized reproductions for discovered discrepancies. Report passes, failures, unimplemented cases, tests not run, and environment errors separately. Counts of discovered files and passing setup tests are not feature completion metrics.

For 0.33.2 the release decision covers the full required language inventory and ordered class lifecycle calls. [TESTING.md](TESTING.md#release-criteria) defines the five recorded Java internal errors that can be accepted for release while remaining strict failures. Any other failure in these inventories blocks release. Keep platform evidence, API gaps and performance measurements visible. Distribution still requires the packaging and publication checks in [docs/versioning.md](docs/versioning.md).

An implementation milestone may be complete while the product remains incomplete. Reports must state that distinction. Changes to the version baseline, required surface, platform coverage, or performance targets are explicit changes to project intent, recorded consistently in the plan and verification contract. Temporary limitations do not redefine the release goals.
