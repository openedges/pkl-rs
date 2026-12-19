# Pkl 0.33.2 local upgrade checkpoint

Recorded on 2026-12-19 KST from `baseline/pkl-0.33.2`, based on `a35b83126`. This is a working-tree checkpoint. Release readiness is false. No tag, publication, hosted build or cross-platform attestation was produced.

All 12 changed upstream snippets matched the pinned Java oracle, and all 34 standard performance modes met the local M7 contract. The whole-language run passed 4,406 of 4,704 required cases. The strict language and large-input performance checks remain open, along with platform and diagnostic gaps detailed below.

## Sources and measurement boundary

The [upstream changelog](https://github.com/apple/pkl/blob/0.33.2/docs/modules/release-notes/pages/changelog.adoc) and [patch diff](https://github.com/apple/pkl/compare/0.33.1...0.33.2) define the change set. The two gitlinks match [references.lock](../../references.lock). The official artifacts are identified by [oracle.lock.json](../../oracle.lock.json).

| Input | Identity |
| --- | --- |
| Pkl | `450a4112bc7b862c2b39535b5ba77e2852c48bbc` |
| Pantry | `04f639691ed27f59237adee84a60315a5f185f62` |
| Java CLI and API | Maven `org.pkl-lang:pkl-tools:0.33.2`, SHA-256 `dc821a7c7fbc1be62a31f92267f6a89674ee9e02a818d3b85dc5f46052f33991` |
| Official native CLI | `pkl-macos-aarch64`, SHA-256 `7f9856933d5008707f784f799c9cb06cd2b7c9f154b53354b1b8a43a28dcf636` |
| Official native documentation CLI | `pkldoc-macos-aarch64`, SHA-256 `cc875b2f0fc868f47285f8059ebbc611466885050e481bae5b53b53e95081f1a` |
| Local host | macOS 27.3 (26C62), Apple M4, arm64, 16 GiB |
| Toolchain | Rust and Cargo 1.98.1, Temurin 21.0.13.1+2-LTS, Python 3.12.14, Node 22.23.2, npm 10.9.8, wasm-bindgen 0.2.108 |
| Browser harness | Playwright 1.64.1, Chromium 1248, Firefox 1555, WebKit 2370 |

Local raw files are under `target/0.33.2/` and are excluded from Git. The commands below use paths relative to that evidence directory for brevity. Java is used for verification only. The two official native binaries are the CLI performance references. Archived M0 Graal measurements retain their earlier Pkl version.

## Patch review

| Change | Rust behavior and coverage |
| --- | --- |
| Signed YAML integers (#2016) | Accumulate with the sign to admit `i64::MIN`, including radix and base-60 paths. Preserve overflow diagnostics. Borrow input without underscores and iterate base-60 segments without a temporary list. |
| Map omission (#2017) | Render an empty object when every value is omitted. Compare JSON, Jsonnet, YAML and plist output including whitespace. |
| Generic and nested generators (#2022, #2041) | Existing binding behavior passed both new inputs before runtime edits. Keep both in the upstream module inventory. |
| Constraint expressions and class properties (#2035, #2045) | Preserve the source section on constant element failures. Avoid caching unchecked prototype defaults, check fresh collection casts from receiver toward owner, and test eager membership and repeated failed reads. |
| Reflection (#2037) | `Module.uri` now returns an ASCII URI. Non-ASCII text is NFC-normalized and UTF-8 percent-encoded. Existing percent escapes, delimiters and internal identity are preserved. This is a breaking change for callers consuming literal Unicode. |
| CLI and standard library (#2040, #2042, #2071, #2072) | Link documentation by minor version. Keep source links on the exact release. Verify existing trailing-empty split behavior, preserve empty shell arguments and return null for oversized semantic version components. |
| Host policy (#2063, #2069) | Apply the allowlist to the entry URI and the underlying archive, retain the authored URI in errors, and exercise native real-path containment through a symlink. A comment inside a netrc macro no longer terminates its body. |
| External products (#2047, #2048, #2058, #2059, #2061) | libpkl C nullability, message ownership and static archive layout, and Java generator comment escaping concern products outside the Rust workspace. No C distribution or JVM generator was added. |

## Differential evidence

The changed input set is the 12 files from `git -C external/pkl diff --name-only 0.33.1 0.33.2 -- pkl-core/src/test/files/LanguageSnippetTests/input`. Run each through `eval --no-cache --no-project` at its original path. Require full stdout, stderr and exit code equality, including the expected diagnostic from `constraints15.pkl`. The initial release build after updating the pins and embedded sources (`before-pkl`, SHA-256 `c216a964ba7a47f6289219d29569b4928b3134d395a1d341f3f4aa1de6ed0e31`) matched 4/12. The first two development captures matched 10/12 and 12/12. The raw records remain in `before/`, `dev1/` and `dev2/`.

The [portable fixture](../../tests/fixtures/m6/pkl/patch_0_33_2.pkl) exercises signed decimal, hexadecimal and sexagesimal inputs, omitted map values, shell, semantic version and split behavior, and repeated access to a constrained default. Its Rust regression uses the captured Java output. The M6 cross-target lane compares live product results with Java.

The language inventory contains 477 requirements, 4,704 ready cases and 11 optional unmapped rev1 cases. There are 3,586 expression cases, 1,014 original modules, 71 package/project cases, one JVM classpath case, 29 historical modules and three selected regressions. The 1,086 upstream language snippets span more than one adapter. Missing and failing cases remain visible.

The M4 packaged lane binds its URI inventory to Java output at the new Pantry revision. The input to the SHA-256 calculation is the LF-joined sequence of `m4:pantry-packaged:module:<uri>` IDs in the runner's order with no final LF. It covers 207 distinct modules from 30 Java-generated packages. The old M0 archive of 206 modules in 29 packages is preserved. The offline dependency files retain their original integrity checks.

## Local verification

The final release binaries used for the patch checks have SHA-256 `0e8953b8488183f5c10fcc8b30415a8cab8b126d7ee995622a255321d8d757b5` (pkl) and `2ba8345abc3158c579b44dea2d50985be8263f5f34fe4d3aa83e68c354fe759c` (pkldoc). `after2/` matched all 12 changed language snippets. `behavior2/` matched all seven additional CLI controls, including allowed and disallowed JAR access, a symlink leaving the root, stacked and repeated constraints, interleaved lookup, and signed YAML boundaries. These comparisons include all three process channels. Nonzero exits count as matches only when Java produced the same error.

The [0.33.2 Java rows](../../tests/fixtures/m2-0.33.2-oracle-deltas/README.md) preserve changed renderer, YAML, metadata, shell, semver, Pair and literal union channels alongside the older captures. The current Java collection cast predicate compares ordered union elements, including duplicates. A set comparison lost the failing source location on reordered or repeated literals. Checking the alternatives in order also avoids building and cloning two sets. Two fresh JVM runs agreed on all 16 predicate pairs.

| Local check | Result and evidence |
| --- | --- |
| Version and packaging | `python3 tools/check_release_version.py --tag v0.33.2` passed. Version output matched for both binaries. Wasm package tests passed 16/16. The shipped module measured 2,002,581 bytes at gzip level 9 against a 2,621,440-byte limit. N-API package tests passed 17/17. Both ESM and CommonJS imported the locally packed tarball. |
| Rust workspace | `CARGO_PROFILE_TEST_DEBUG=0 CARGO_BUILD_JOBS=4 python3 tools/local_verify.py --suite workspace --continue-on-error --output-root target/0.33.2/rust3` passed all seven steps. These cover xtask verification, rustfmt, locked workspace Clippy with warnings denied, both Wasm Clippy configurations, Wasm check and locked workspace tests. 2,691 tests passed, zero failed and three were ignored by the default command. |
| Ignored checks | The M1 frontend runner invokes the ignored frontend probe. The explicit Temurin 21 lowercase check passed all 8,912,896 single-code-point contexts and 29,791 two-sigma combinations in `sigma2/`. The explicit Protobuf strict gate failed with 18 reference nonpasses in `protobuf2.log`. Java renderer internal errors receive no compatibility credit. |
| Manifests and JS | `aux3/` passed the inventory checks. Python ran 549 tests, including one skip. The Node tooling suite passed 384/384. |
| M0 full Java acquisition | `m0-full/` recorded 1,142 of 1,246 inputs. The 103 blocked inputs require upstream package service (68), generated TLS (3), JVM fixtures (1) or the direct formatter adapter (31). The unexpected exit on `api/list.pkl`, record `6ab4abab004cfbd0ff3bd4d8`, was an out-of-memory error at the pinned 512 MiB heap. The separately defined M2 profile for this input uses 2 GiB. |
| M1 Java Host and platforms | `host3/` passed all five observations, including the exact timeout message. The strict platform run in `m1-strict/` stopped during Node's function metadata sequence. No completed strict cross-target comparison is claimed. |

The failing M1 arity diagnostic includes an extra type-alias frame relative to the archived Pkl 0.32.0 expectation. For diagnosis, `seq/` replayed 127 input sequences twice against the N-API artifact from `m1-strict/` and the pinned Java evaluator. The two arity and value errors for that fixture matched Java 0.33.2 in both repetitions. Across those sequence calls 2,268 of 2,334 matched, with 66 differences. The observations cover complete tagged UTF-16 strings returned by the sequence API. They do not cover all M1 scenarios or replace the failed contract.

## Coverage by milestone

Run the product and stress lanes with `python3 tools/local_verify.py --suite packages --suite m3 --suite m4 --suite m5 --suite m6 --suite m7-fuzz --suite m7-soak --all-soak-targets --full-corpus --continue-on-error --output-root target/0.33.2/compat2`. All 31 steps passed. The table gives 12-character SHA-256 prefixes for the local raw report files under `compat2/`.

| Report | SHA-256 prefix | Outcome |
| --- | --- | --- |
| `m3/diff/report.json` | `c3fbdca1e1f8` | 118/118. 77 renderer cases, 13 output-file cases and 28 Pkl binary decode cases. |
| `m4/diff/report.json` | `80e65f95175f` | 434/434, including 218 packaged, 130 development and 86 static cases. All 16 requirements passed. |
| `m5/diff/report.json` | `49f717672514` | 154/154 across CLI, Rust API, REPL, server, documentation and formatting. All 16 requirements passed. JVM code generators remain out of scope. |
| `m6/diff/report.json` | `9214eae2be06` | 81/87 matched. The other six are explicit capability boundaries. Chromium, Firefox and WebKit smoke runs passed. |
| `m7-fuzz/fuzz/report.json` | `e390c3e7ccd8` | 215/215 seeded comparisons across seven categories. |
| `m7-soak/soak/report.json` | `eef5be094c1d` | All six standard scenarios stayed within bounds on each of native, Wasm on Node and N-API on Node. |

The separate M1 frontend and lifecycle controls passed. The runtime rerun in `runtime4/` matched six values and two diagnostics. The `forcing-cycle` diagnostic still differed. Both the normal platform run and `--verify-contract` in `arch3/` stopped on the archived function metadata expectation. The historical Python suite in `history2/` passed all 784 tests. It checks immutable 0.32.0 source copies and locks against the pinned report, and still checks producer tools against the working tree. The M2 class lifecycle report in `lifecycle3/` compared 2,782 calls across 334 sequence executions. 2,688 calls passed. Its contract failed and five groups retain explicit gaps.

## Whole-language result

`python3 tools/m2_language.py --output target/0.33.2/lang5 --module-workspace-profile upstream-original-modules-v1 --workers 4 --record-only` executed all 4,704 required cases. The report SHA-256 is `8843f2a854c87c5819da399f21bc60d94d7ba5cc5562e11cc58cfda1f36c83c1`. Source and artifact identities stayed stable. `--verify-report` passed. Both `--verify-development` and `--verify-full` exited 1.

| Adapter group | Pass | Mismatch | Oracle error |
| --- | ---: | ---: | ---: |
| Expression strings | 3,290 | 42 | 254 |
| Original modules | 1,012 | 0 | 2 |
| Packages and projects | 71 | 0 | 0 |
| JVM classpath, historical modules and selected regressions | 33 | 0 | 0 |
| Total | 4,406 | 42 | 256 |

The 42 direct mismatches include type checks, methods, read behavior, collection constraints and diagnostics. Of the expression oracle errors, 167 reference the unavailable `pkl.ref.Domain` type. In the original modules `errors/traceThenIterateUndefinedMember.pkl` and `types/typeAlias6.pkl`, both processes returned 1 with identical stdout and stderr. Java printed a trace or warning before the Pkl error header. The adapter rejects this prefix and both records remain oracle errors. The full gate reported 38 incomplete requirements and 429 incomplete case entries. This includes 133 required rows without requirement links, two of which also had oracle errors. Eleven further optional rev1 rows remain unmapped. The 88 separate metamorphic comparisons had 81 passes and seven mismatches.

## Memory follow-up

The first complete standard soak in `soak2/` flagged monotonic second-half growth for `napi-node/cyclic-graphs` (+4,800,512 bytes, 14,854.8 bytes per iteration, R² 0.965). The final standard run recorded 18 bounded results. The earlier signal remains relevant. In `cycle2/`, three separate 600-iteration runs of the same Node scenario ended at 120,208, 119,632 and 120,128 KiB of self RSS. A 12,000-iteration extension with 60 warmups, exposed GC and 1,200-iteration sampling went from 132,368 to 132,480 KiB across the last five samples. This longer run is diagnostic evidence only. It does not establish leak freedom for arbitrary workloads.

## YAML and Listing optimization

A sample of the initial CLI attributed 331 of 368 samples to key comparison. Reading a late element repeatedly searched a large candidate list. The VM now indexes a parentless dense Listing directly when the member kind and integer key agree. It still forces the selected member through the normal VM path. The fallback for inherited or interleaved members checks the key before searching candidates. The signed YAML parser borrows unseparated literals and accumulates base-60 components without a temporary vector.

The extra `bench-yaml/` workload parses a flow sequence containing 24,000 signed integers generated by `(i * 139) % 65536 - 32768` for `0 <= i < 24000`. It reads the length, first element and last element. The input SHA-256 is `3e06e7291dd87b3480ee8c420408c0c5df8a33171e44de037e508c52650cd3f8`. Each invocation uses a fresh CLI process with `eval --no-project --no-cache`. The three binaries rotate starting order across 17 rounds, discarding two warmups per binary. Wall time includes process launch and termination. Peak RSS comes from macOS `wait4`. Every run matched the pinned JVM's raw output, error channel and exit status.

| Binary | Median wall time | Middle 50% | Median peak RSS |
| --- | ---: | ---: | ---: |
| Rust after pin and stdlib update, before optimization | 461.627 ms | 461.086–462.195 ms | 35.92 MiB |
| Final Rust | 31.734 ms | 31.626–32.470 ms | 36.06 MiB |
| Official Pkl 0.33.2 native image | 28.784 ms | 28.230–29.397 ms | 59.42 MiB |

The Rust change improved median time by 14.55× with 144 KiB higher median peak RSS. This specific query still took 1.10× the official native time. Earlier exploratory observations under concurrent build load are retained in `perf-loaded/` and excluded from this table. This extra workload carries no M7 release credit.

## M7 performance and platform limits

Run `python3 tools/m7_benchmark.py --profile full --baseline both --output target/0.33.2/bench/bench`. Both `--verify-report` and `--verify-strict` passed. The report SHA-256 starts with `5e340359ae1b0313`. This capture used five cold samples and nine warm measurement windows with 10–45 seconds of warmup. All 34 workload modes were verified for correctness and passed their Temurin 21 comparisons. The 15 native-image comparisons passed individually. Across those 15 workloads, elapsed time ranged from 0.043× to 0.958× and peak RSS from 0.143× to 0.752× the official binary. Historical GraalVM observations are excluded from these totals.

| Workload | Rust | Official native image | Time ratio | Peak RSS ratio |
| --- | ---: | ---: | ---: | ---: |
| Scalar, cold CLI | 5.09 ms | 8.77 ms | 0.580 | 0.565 |
| Collections, cold CLI | 5.19 ms | 9.90 ms | 0.524 | 0.434 |
| Reflection, cold CLI | 8.46 ms | 9.87 ms | 0.857 | 0.752 |
| REPL session, cold CLI | 6.70 ms | 157.25 ms | 0.043 | 0.354 |
| Server session, steady state | 40.46 µs | 173.46 µs | 0.233 | 0.143 |
| Documentation, single package | 15.38 ms | 16.05 ms | 0.958 | 0.648 |

The separate full JS analysis in `bench/js-analysis/` (report SHA-256 prefix `f782ee0a0a40ef51`) covered text evaluation and typed conversion on N-API, Node Wasm, Chromium, Firefox and WebKit. Browser memory criteria use linear memory, exposed JS heap and compressed module size under [INTENT.md](../../INTENT.md). Linear memory was 3.8–4.0 MiB. Reported total browser process RSS was 118.1–1,287.1 MiB, including ratios above the JVM. Full browser RSS parity is not claimed.

The local M7 audit in `bench/release.log` returned `local_strict_gates_passed: true` and `release_ready: false`. It leaves Darwin x64, Linux x64 and arm64 on GNU and musl, Windows x64 MSVC and hosted CI unverified. The M1 and M2 checks and the Protobuf strict gate retain their independent failures.

## Large-input performance

The separate `--suite scale --profile full --baseline both` run in `scale/bench/` verified all 15 raw results. The report integrity check passed and the strict check failed. Thirteen of 15 Temurin comparisons and five of seven official native comparisons passed. The main report SHA-256 starts with `fc9cde7c492961f7` and the JS analysis report with `e77e47088754c7c6`.

| Workload over the time limit | Rust | Reference | Time ratio | Peak RSS ratio |
| --- | ---: | ---: | ---: | ---: |
| 56-module generator, cold CLI | 96.12 ms | 46.83 ms native | 2.053 | 0.695 |
| 56-module generator, persistent | 49.65 ms | 10.56 ms JVM | 4.703 | 0.417 |
| 56-module generator, fresh evaluator | 63.95 ms | 17.40 ms JVM | 3.675 | 0.319 |
| YAML configuration translation, cold CLI | 18.42 ms | 15.56 ms native | 1.184 | 0.717 |

A three-second macOS `sample` capture of each persistent Rust probe is in `hotspots/`. Both probes checked their results against the previously captured Java bytes. For the generator, the leading top-of-stack samples included `poll_fast_run` (161), `step` (110) and `memmove` (98). For translation, they included `poll_fast_run` (126), dropping values (124), freeing allocations (124), `memmove` (110) and cloning values (95). No single leaf dominated either trace. The translation profile isolates repeated evaluation and cannot attribute the entire cold CLI gap. Further work should measure VM dispatch and repeated value copying separately before changing their semantics.

## Interrupted and superseded runs

- The first M0 Java replay detected two input changes during migration, the new M6 source and its case registration. The original record and failed replay are under `m0-smoke/`. A fresh pair under `smoke2/` recorded and replayed 7/7 cases with matching input inventories. The three selected regressions were recorded separately. These are Java harness results.
- The initial workspace compile and M2 captures `lang/` through `lang4/` were interrupted when runtime or test inputs changed. Early observations include the cycle diagnostic, stale JVM frames and old expression expectations. They do not establish a stable-source gate.
- Focused builds caught an ambiguous test conversion and a fixture Host that rejected standard library resolution. After correcting the harness, its seven tests passed. The first tooling run also exposed stale version checks in the product tests.
- The first complete Rust run exposed 15 failed test targets with historical expectations. After rechecking against Java, a second run exposed the separate historical union-predicate expectation. The final `rust3/` workspace pass includes those tests. The first explicit lowercase run lacked `/tmp/sigma_multi.txt`. A fresh run used Java-generated expectations for both channels, retained in `sigma/` and `sigma2/`.
- The historical verification suite in `aux2/` initially had two errors and eight failures comparing frozen sources with the upgraded live checkout. The first Protobuf invocation also used an unsupported output location. The two explicit reruns under `target/m2/` reproduced the reference nonpasses.
- Builds contending for a Cargo directory or exceeding capture time limits affected `arch/`, `arch2/`, `arch3/`, `lifecycle/` and `lifecycle2/`. Warmed build outputs were reused where allowed. The final standalone runtime rerun and fresh class lifecycle capture above supersede those build failures. The old Host expectation used `second(s)`. The observed Java 0.33.2 message uses `seconds`.
- Early `compat1/` M4 and `safety/` fuzz comparisons had unstable sources. The first soak lacked a built addon. The later runs preserve fresh directories and check input stability. No CI attestation or release publication was attempted.
