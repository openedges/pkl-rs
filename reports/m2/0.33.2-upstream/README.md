# Pkl 0.33.2 class lifecycle and keyword queries

Local checkpoint for `c0b70c772609621a7191da576f61362cd6f1f042`, December 22, 2026.
**The pinned release remains blocked.** The JS diagnostic difference is
resolved. The upstream evaluator still raises internal errors on three
keyword queries and two calls that close a cycle in a class hierarchy.

## Results by implementation

| Check | Pinned 0.33.2 and current Rust | Separate Java and Rust proposals |
| --- | --- | --- |
| Required language inventory | 4,717 of 4,720 accepted | Only the three affected inputs rerun, twice each |
| Keyword queries on `result` | 3 matching internal errors, success required | All 6 queries returned the expected value |
| Ordered class inventory | All 2,782 calls matched, 2,780 accepted | 2,782 accepted |
| Extra property lookup after mutual inheritance | Java timed out twice, Rust stopped the cycle | Both reported a missing property and completed the next call |
| JS ordered value or diagnostic payloads | 2,782 of 2,782 per environment | Not run |

No reference pin, upstream checkout, success requirement or historical
capture was changed. The two patches in this directory are research
artifacts. No patched code is used in the release build or in the
pinned compatibility checks.

## Reading a result without a synthetic expression

In `VmUtils.buildSyntheticModuleText`, Java writes each local key directly
after `local`. A quoted name such as `` `true` `` loses its backticks.
The generated declaration then fails to parse. The same applies to
`` `false` `` and `` `null` ``. This is a reproducible parser failure
inside the expression evaluator, independent of the earlier JIT variation.

For the three unchanged `token-stage97-*-identifier-classes.pkl` inputs,
the public module export API gives access to the result today. In Rust
the caller can use the returned `PModule` directly.

```rust
let module = evaluator.evaluate(&source)?;
let result = module.properties.get("result");
```

The corresponding Java call is `evaluator.evaluate(source).getProperty("result")`.
Each test ran a failing expression query followed by direct module export
twice on the same evaluator. The two processes agreed on the complete
stdout and stderr streams for every input. All six exports on each side
returned `List(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11)`. A full export can force
other module members. An automatic fallback could change evaluation order
or produce a different error, so the public query behavior is unchanged.

The [Java proposal](pkl-0.33.2.patch) uses `Lexer.maybeQuoteIdentifier`
to preserve the spelling of local declarations. The [Rust counterpart](pkl-rs.patch)
uses the shared identifier quoting routine in the exceptional-name path.
Both scalar probes then succeeded with the original expression, empty
stderr and identical stdout. The ordered adapter also exercised repeated
queries on one evaluator and a quoted name containing a hyphen.

## Preventing cycles in the superclass chain

The class branch of Java's `ClassNode.checkSupertype` only tests direct
self-reference. In `super-mutual`, the last link closes the chain
`A → B → A`. Method collection overflows the stack. Both evaluators
retain the published identities, so subsequent `isB` and `isA` calls
succeed. In two extra sequences Java completed those first three calls
and timed out at 20 seconds on `construct = new A {}.missing`. Rust
returned a cyclic-parent diagnostic and then `true`. Neither extra
call receives compatibility credit.

The proposals check the candidate parent's ancestry before installing
the link. They use the existing class identity checks and report the
name of the class whose definition closes the cycle. Both implementations
returned an ordinary `PklException` with source locations on the first
query. They subsequently returned `true`, `true`, a missing-property
diagnostic and `true`. This also held for a three-class cycle. Controls
cover direct self-reference, a closed superclass and valid inheritance.

The paired run exercised 50 focused calls across nine cases and 2,782
inventory calls across 334 sequence executions. Every comparison matched
on status, stdout, stderr and exception class. Comparing every inventory
channel with the pinned run found changes only in the first call of
`super-mutual` in each repetition. Both implementations changed status,
exception class and stderr on those calls. All other channels stayed
byte-identical. This is evidence for a possible upstream fix. Adopting
those semantics requires a reference decision and fresh qualification.

## Binding diagnostics and replay

The [previous run](../0.33.2-interpreted-stacks.md) found different
platform labels and first Java frames on the JS adapters. The new mandatory
`m2-interpreted-class-cycle` scenario failed against the earlier binaries.
The development bindings now accept the measured Temurin platform as an
optional sixth argument. A shared runtime check validates it, and the
existing interpreter frame projection supplies the diagnostics. Omitting
the option preserves ordinary evaluation. The scenario checks the entire
first error, subsequent successes, repeatability, invalid fields and
isolation from unprofiled calls. Both new Java captures matched the
checked-in 69,006-byte fixture.

Node 22.23.2, Chromium 156.0.8078.4, Firefox 157.0 and WebKit 27.2
each matched all 18 supplemental calls and the 2,782 ordered inventory
calls with the profile. The comparator checked the exact UTF-8 bytes
of the JS protocol tag and the full value or error payload. JS exposes
no separate exception-class channel. The native four-channel comparison
remains mandatory.

## Reproduce the isolated proposals

From the repository root, with the pinned JDK, jar and Rust toolchain
available, use fresh relative output paths. The archive contains the
source checkpoint. The patch target is the archive copy.

```sh
set -eu
report=reports/m2/0.33.2-upstream
copy=target/m2/proposed-rust-new
mkdir -p target/m2
mkdir "$copy"
git archive c0b70c772609621a7191da576f61362cd6f1f042 \
  .cargo Cargo.toml Cargo.lock rust-toolchain.toml crates xtask > "$copy/input.tar"
tar -xf "$copy/input.tar" -C "$copy"
git apply --directory="$copy" < "$report/pkl-rs.patch"
cargo build --manifest-path "$copy/Cargo.toml" --target-dir "$copy/build" \
  --locked -p pkl-runtime --example class_lifecycle_probe
python3 "$report/check.py" "$copy/build/debug/examples/class_lifecycle_probe" \
  target/m2/proposed-pair-new
```

[The comparison script](check.py) verifies the base oracle, copies two
Java sources into a new directory and applies the patch there. It adjusts
only the Paguro import for the shaded tools jar, compiles the copies with
`javac -proc:none` and places those classes first on a private classpath.
It uses the project's lifecycle comparator, saves all channels and rejects
missing calls, internal errors, timeouts and differences. Its outputs are
outside both official report formats. This focused build does not exercise
the upstream Gradle build, publication or the full upstream test suite.

## Verification and limits

The original M1 functional run reproduced a forcing-cycle mismatch. Java
with the default JIT printed 714 repetitions and the Rust probe used its
ordinary diagnostic. Three additional comparisons with the interpreter
returned 713 repetitions and the same complete error bytes on both sides.
The tooling follow-up `e414fcff90d59e5df383c048429926d2e52f0f26` applies
the existing M2 interpreter settings to M1 reference comparisons. It
changes only the M1 collector and its tests. Performance-profile comparisons
and timed forks retain their own JVM settings. No timings from this run
qualify a performance claim.

The full M2 acquisition used the recorded upstream module workspace profile.
All 3,602 scalar comparisons matched on exit code and both complete streams.
The three named inputs and their three dependent token requirements account
for six full-gate failures. The other 1,118 required cases and all 88
metamorphic checks passed. Eleven optional unmapped entries remain outside
the execution count. The language and class report integrity checks passed.
The language development and full checks and the class contract exited 1.

The callback probe replayed seven results twice each, including a failed
nested evaluation, missing resource, I/O failure, invalid URI, denied read
and external-reader failure. The identity probe repeated the five URI,
source and evaluator observations twice. The [earlier lifecycle boundaries](../0.33.2-interpreted-stacks.md#class-initialization)
still apply. The scalar adapter cannot establish general Host reentry,
JVM heap ownership or terminal cancellation equivalence. A separate
M1 nested-read experiment still records an outer Java error.

| Local check | Outcome |
| --- | --- |
| Reference pins, formatting, workspace Clippy with warnings denied, Wasm runtime compilation | Passed |
| Locked workspace tests | 2,724 passed across 381 harnesses, 3 excluded by default |
| Excluded tests, run separately | M1 frontend and exhaustive final sigma passed. Historical Java04 Protobuf strict failed with 18 reference nonpasses. All 240 regular and 8 pre-renderer comparisons matched. |
| Final inventory and tooling tests | Inventory fresh, 559 Python tests and 384 JS tests passed |
| M1 functional and platform checks | 6 values and 3 diagnostics matched. All 6,078 primitive results matched on each of Rust, Node and Chromium. Raw and architecture checks passed. |
| M3, full M4, M5 | 118, 434 and 154 comparisons passed respectively |
| M6 | 81 executable cases passed. Six capability boundaries received no pass credit. |

The Protobuf result belongs to the [historical 0.32.0 corpus](../stage160-gc-protobuf-remediation/README.md).
The first class build exceeded its 240-second limit during simultaneous
compilation. The retry used a fresh directory and the same limit and
finished the build in 217 seconds. The first JS regression run, outdated
test manifest, exploratory compilation, patch application and premature
supplemental replay failures remain in local logs. None received pass
credit. There was no hosted CI, cross-OS qualification, new performance
qualification, push, tag or publication.

## Evidence

Local Apple M4, 16 GiB, macOS 27.3 arm64, Rust and Cargo 1.98.1,
Temurin 21.0.13.1+2-LTS, Python 3.12.14, wasm-bindgen 0.2.108 and
Playwright 1.64.1. The pinned submodules were Pkl
`450a4112bc7b862c2b39535b5ba77e2852c48bbc` and pkl-pantry
`04f639691ed27f59237adee84a60315a5f185f62`. The interpreter flags were
`-Xint -Xss2m -XX:MaxJavaStackTraceDepth=1024`. The original
[repeatability experiment](../0.33.2-interpreted-stacks.md#why-the-jvm-configuration-matters)
explains why all three options matter.

The local evidence directory is `target/0.33.2/m2-residual-fcd72f8f7/`.
The suffix identifies the starting commit. The files `revision`,
`tool-revision`, `host.log`, `commands.log` and `results.log` identify the
two source checkpoints, machine, commands and exits. Neither M1-only
tooling file is part of the M2 source set.

- `lang/` and `class2/` contain the official captures. `class/` holds
  the build timeout. `final-host/`, `other/` and `export-test/` hold
  callback, identity, timeout and public API observations.
- `binding-control/`, `binding-calls/` and `binding-inventory/` preserve
  the JS input and output records. `compat/` and `m4/` hold adjacent
  suites. `m1-interpreter/` and `m1-final/` retain the repeat trials
  and post-commit M1 results. The separate strict Protobuf run used
  `target/m2/verification-c0b70c772/`.
- `proposal1/` contains early controls and Java experiments.
  `proposal-full/` retains the two-proposal run and class hashes.
  `keyword-paired/` contains the separate scalar comparisons.
  `pair-changes.json` lists every inventory delta against the pinned run.

Run the official checks separately in new directories.

```sh
python3 tools/m2_language.py --output target/m2/lang-residual-new \
  --module-workspace-profile upstream-original-modules-v1 --workers 5 --record-only
python3 tools/m2_language.py --verify-report target/m2/lang-residual-new
python3 tools/m2_class_lifecycle.py --output target/m2/class-residual-new --record-only
python3 tools/m2_class_lifecycle.py --verify-report target/m2/class-residual-new
python3 tools/m1_runtime.py --output target/m1/functional-residual-new
python3 tools/m1_platforms.py --output target/m1/platforms-residual-new
python3 tools/m1_platforms.py --verify-contract --output target/m1/contract-residual-new
```

Run each of the three failing gates independently to collect every result.

```sh
python3 tools/m2_language.py --verify-development target/m2/lang-residual-new
python3 tools/m2_language.py --verify-full target/m2/lang-residual-new
python3 tools/m2_class_lifecycle.py --verify-contract target/m2/class-residual-new
```

| Artifact | SHA-256 |
| --- | --- |
| `references.lock` | `aef2aa93e2d6651d7efaf5828766503c97a1f7fa56899330d800d5f03188f035` |
| `oracle.lock.json` | `25492932322c516614a4bf0eb01977e64c6b1ec9dfa9d1f6997fe979a094a0bd` |
| `.cache/oracle/pkl-tools-0.33.2.jar` | `dc821a7c7fbc1be62a31f92267f6a89674ee9e02a818d3b85dc5f46052f33991` |
| `lang/report.json` | `a82aaaee7789241b9b7480ef89e057274e114bdba5f9162aacba8c5223d7294a` |
| `lang/artifacts/language_probe` | `808a706236425bd23489dd0d899d8bdfda9078836ce3caddcc9c79dc6d619542` |
| `class2/report.json` | `fa7e29d6dd054a8c9c976f2dbab18ceab2308abd48966c944e293ae9fdfef19a` |
| `class2/binaries/class_lifecycle_probe` | `af52501ceb2c592453dcb4cb08f4017809071153bb8329f9969fd22d8fe0c9a5` |
| `class2/sequences/super-mutual/0/java/0.stderr.bin` | `1899f5f457fd9e710ed1218e357fcfa93828f1f534502924fa86971fab94c051` |
| `compat/m1/platforms/pkl_napi.node` | `a55870d2ba3045e5879c68bcae90d807ba65e69c8c7b508a2b15fa1404b287a4` |
| `compat/m1/platforms/wasm/pkl_wasm_bg.wasm` | `d0e31e61618443d25f69e58f61de6d63335ba4f6862261c3d87462d97eb8bfe8` |
| `m1-final/m1/runtime/report.json` | `5b4fa205de1ec2a921c2642761a7a608caca942fb6119cf539d6215c72c4c7ce` |
| `m1-final/m1/platforms/report.json` | `7747bca5b519d4ab513d4f6a8893d1081b144330c1299bb14d6c4ca7f3d136fa` |
| `proposal-full/sha256.json` | `8f537947210ee6831262d3d3183d222e3d1dbd05c4c26465ca0d1d292da06534` |
| `pair-changes.json` | `c2f252398b2d23c45f9a94326ba29b4aeb86984ce52964be7f3ea9165a06899d` |
| `pkl-0.33.2.patch` | `fd9f1ab2ccd3ef396f939e20bf6c3b3bdd31fe9871182806622106f61d7bf1be` |
| `pkl-rs.patch` | `6e53343ec3fff68a7ff26db244fda9b258fc5c63f2e8f824edb235e6edeaeabb` |
| `check.py` | `2fa2f907d5c540a7a56e7e6fee415f4f3950357020f5aeb3255de75216445172` |
