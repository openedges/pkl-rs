#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests for tools/local_verify.py and GitHub Actions cost/packaging separation."""
from __future__ import annotations

import base64
import hashlib
import io
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))

import check_linux_glibc
import check_release_version
import local_verify
import render_homebrew_formula


class LocalVerifyAndWorkflowContractTests(unittest.TestCase):
    def test_strict_verification_help(self) -> None:
        for tool in ("m3_differential", "m4_differential", "m5_differential", "m6_differential", "m7_fuzz"):
            with self.subTest(tool=tool):
                help_text = subprocess.check_output(
                    [sys.executable, ROOT / "tools" / f"{tool}.py", "--help"], timeout=30
                )
                self.assertIn(b"--verify-strict", help_text)
                self.assertNotIn(b"option_strings", help_text)

    def test_ci_workflow_is_minimal_ubuntu_only_without_expensive_suites(self) -> None:
        ci_text = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        # Must never schedule costly macOS (10x) or Windows (2x) runners on push/PR.
        self.assertNotIn("macos-", ci_text)
        self.assertNotIn("windows-", ci_text)
        self.assertIn("runs-on: ubuntu-24.04", ci_text)
        # Must keep minimal check + packaging smoke jobs and exclude heavy suites.
        self.assertIn("check-and-test:", ci_text)
        self.assertIn("package-smoke:", ci_text)
        for forbidden in (
            "m2_language.py",
            "m3_differential.py",
            "m4_differential.py",
            "m5_differential.py",
            "m6_differential.py",
            "m7_fuzz.py",
            "m7_memory_soak.py",
            "m7_js_analysis.py",
            "playwright install",
            "actions/setup-java",
        ):
            self.assertNotIn(forbidden, ci_text, f"Expensive step {forbidden!r} must live in local verification, not ci.yml")
        # Must enforce the 2.50 MiB gzip-9 .wasm budget during packaging smoke.
        self.assertIn("2621440", ci_text)
        # Must never invoke `npm pack packages/...` without leading `./` (npm parses bare `a/b` as GitHub shorthand).
        self.assertNotIn("npm pack --dry-run packages/", ci_text)
        self.assertNotIn("npm pack packages/", ci_text)
        # Must restrict push/PR branch triggers per Branch Policy (main and release/**).
        self.assertIn("- main", ci_text)
        self.assertIn("'release/**'", ci_text)
        self.assertIn("check_release_version.py", ci_text)

    def test_release_caches_exclude_staged_uploads(self) -> None:
        workflow = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        for job in ("package-macos-windows", "package-wasm"):
            with self.subTest(job=job):
                body = workflow.split(f"  {job}:\n", 1)[1].split("\n  package-", 1)[0]
                cache = body.split("uses: actions/cache@", 1)[1].split("key:", 1)[0]
                # A cached target/ also restores tarballs from earlier releases.
                paths = cache.split("path: |", 1)[1].split()
                self.assertTrue(paths)
                for path in paths:
                    self.assertFalse(Path("target/release-stage").is_relative_to(path), path)
                    self.assertFalse(Path(path).is_relative_to("target/release-stage"), path)

    def test_release_workflow_triggers_only_on_tags_or_dispatch_and_covers_all_7_napi_targets(self) -> None:
        rel_text = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
        # Never triggers on pull_request or branch pushes without tag filter.
        self.assertNotIn("pull_request:", rel_text)
        self.assertIn("tags:", rel_text)
        self.assertIn("'v*'", rel_text)
        self.assertIn("workflow_dispatch:", rel_text)
        for job in (
            "verify-tag:",
            "package-linux-portable:",
            "package-macos-windows:",
            "package-wasm:",
            "package-crates:",
            "assemble-and-release:",
        ):
            self.assertIn(job, rel_text)
        self.assertIn("check_release_version.py", rel_text)
        for addon in (
            "pkl_napi.darwin-arm64.node",
            "pkl_napi.darwin-x64.node",
            "pkl_napi.linux-x64-gnu.node",
            "pkl_napi.linux-arm64-gnu.node",
            "pkl_napi.linux-x64-musl.node",
            "pkl_napi.linux-arm64-musl.node",
            "pkl_napi.win32-x64.node",
        ):
            self.assertIn(addon, rel_text)
        self.assertIn("SHA256SUMS.txt", rel_text)
        self.assertIn("gh release create", rel_text)
        # Manual workflow_dispatch on a tag must respect publish_github_release=false
        # instead of clobbering live release assets (and desyncing Homebrew SHA-256).
        self.assertIn(
            "(github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')) || (github.event_name == 'workflow_dispatch' && inputs.publish_github_release)",
            rel_text,
        )
        self.assertIn("npm publish", rel_text)
        self.assertIn('--npm-bundle target/release-bundle', rel_text)
        self.assertLess(rel_text.index('--npm-bundle "${BUNDLE_DIR}"'), rel_text.index('npm publish "${TGZ}"'))
        self.assertIn('--npm-bundle "${BUNDLE_DIR}" --npm-pending', rel_text)
        self.assertIn('done <<< "${PENDING}"', rel_text)
        self.assertIn("openedges-pkl-wasm-*.tgz", rel_text)
        self.assertIn("openedges-pkl-napi-*.tgz", rel_text)
        self.assertIn("verify_napi_addons(napi_tgz,", rel_text)
        self.assertIn("--tag next", rel_text)
        self.assertIn("unset NODE_AUTH_TOKEN NPM_TOKEN", rel_text)
        self.assertIn("environment: npm", rel_text)
        self.assertIn(
            "(github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')) || (github.event_name == 'workflow_dispatch' && inputs.publish_npm)",
            rel_text,
        )
        self.assertNotIn("secrets.NPM_TOKEN", rel_text)
        self.assertNotIn(":_authToken=", rel_text)
        self.assertIn("publish_crates:", rel_text)
        self.assertIn("environment: crates.io\n", rel_text)
        self.assertIn(
            "(github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')) || (github.event_name == 'workflow_dispatch' && inputs.publish_crates)",
            rel_text,
        )
        self.assertIn("rust-lang/crates-io-auth-action@", rel_text)
        self.assertIn("CARGO_REGISTRY_TOKEN: ${{ steps.crates-auth.outputs.token }}", rel_text)
        self.assertNotIn("secrets.CARGO_REGISTRY_TOKEN", rel_text)
        self.assertIn("cargo publish --locked", rel_text)
        self.assertIn("already exists on crates\\.io index|is already uploaded", rel_text)
        self.assertIn("pkl-lang", rel_text)
        self.assertIn("publish_homebrew:", rel_text)
        self.assertIn(
            "(github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v') && !contains(github.ref, '-')) || (github.event_name == 'workflow_dispatch' && inputs.publish_homebrew)",
            rel_text,
        )
        self.assertIn("TAP_REPO: ${{ inputs.homebrew_tap_repo || 'openedges/homebrew-tap' }}", rel_text)
        self.assertIn("HOMEBREW_TAP_TOKEN", rel_text)
        self.assertIn("openedges/homebrew-tap", rel_text)
        self.assertIn("render_homebrew_formula.py", rel_text)
        self.assertIn("ruby -c", rel_text)
        # Must never invoke `npm pack packages/...` without leading `./` (npm parses bare `a/b` as GitHub shorthand).
        self.assertNotIn("npm pack packages/", rel_text)
        # Every third-party action reference must remain commit-SHA pinned.
        for match in re.finditer(r"uses:\s+([^\s#]+)", rel_text):
            ref = match.group(1)
            self.assertRegex(ref, r"^[^@]+@[0-9a-f]{40}$", f"Unpinned action in release.yml: {ref}")

    def test_ci_workflow_actions_are_sha_pinned(self) -> None:
        ci_text = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        for match in re.finditer(r"uses:\s+([^\s#]+)", ci_text):
            ref = match.group(1)
            self.assertRegex(ref, r"^[^@]+@[0-9a-f]{40}$", f"Unpinned action in ci.yml: {ref}")

    def test_python_test_discovery_accounts_for_every_file_in_tools_tests(self) -> None:
        all_files = sorted(f"tools/tests/{p.name}" for p in (ROOT / "tools" / "tests").glob("test_*.py"))
        discovered = local_verify.discover_python_test_modules(ROOT)
        active = discovered["active"]
        historical = discovered["historical"]
        self.assertEqual(sorted(active + historical), all_files, "No test_*.py file may be silently omitted")
        self.assertEqual(set(active) & set(historical), set())
        # Verify M1 (8), M2 (22), core (13), and M3-M7 (16) active modules are all included.
        self.assertGreaterEqual(len(active), 59)
        self.assertGreaterEqual(len(historical), 75)
        for required in (
            "tools/tests/test_local_verify.py",
            "tools/tests/test_runtime_fixture_links.py",
            "tools/tests/test_vendor_sources.py",
            "tools/tests/test_m1_platforms.py",
            "tools/tests/test_m2_language.py",
            "tools/tests/test_m7_benchmark.py",
        ):
            self.assertIn(required, active)

    def test_platform_js_test_discovery_accounts_for_all_files(self) -> None:
        all_js = sorted(f"tools/platform/{p.name}" for p in (ROOT / "tools" / "platform").glob("*.test.mjs"))
        discovered = local_verify.discover_platform_js_tests(ROOT)
        self.assertEqual(discovered, all_js)
        self.assertGreaterEqual(len(discovered), 41)
        self.assertIn("platform-js-tests", local_verify.PRESETS["quick"])
        self.assertIn("platform-js-tests", local_verify.PRESETS["full"])
        self.assertIn("platform-js-tests", local_verify.PRESETS["full-strict"])

    def test_check_linux_glibc_version_parsing_and_max_detection(self) -> None:
        self.assertEqual(check_linux_glibc.parse_version("2.28"), (2, 28, 0))
        self.assertEqual(check_linux_glibc.parse_version("2.3.4"), (2, 3, 4))
        sample = "0x0010: Name: GLIBC_2.2.5\n0x0020: Name: GLIBC_2.28\n0x0030: Name: GLIBC_2.17\n"
        self.assertEqual(check_linux_glibc.max_glibc_version(sample), (2, 28, 0))
        self.assertGreater(check_linux_glibc.max_glibc_version("Name: GLIBC_2.38"), (2, 28, 0))

    def test_check_release_version_lockstep_and_tag_validation(self) -> None:
        # Live repo must be in lockstep across Cargo.toml, internal workspace deps, and both npm packages.
        live = check_release_version.verify_versions(ROOT)
        current_ver = live["Cargo.toml"]
        self.assertRegex(current_ver, check_release_version.SEMVER_RE)
        self.assertEqual(live["packages/pkl-wasm/package.json"], current_ver)
        self.assertEqual(live["packages/pkl-napi/package.json"], current_ver)
        self.assertEqual(live["Cargo.toml:[workspace.dependencies].pkl-runtime"], current_ver)
        self.assertEqual(live["Cargo.toml:[workspace.dependencies].pkl"], current_ver)
        live_tagged = check_release_version.verify_versions(ROOT, tag=f"refs/tags/v{current_ver}")
        self.assertEqual(live_tagged["tag"], current_ver)

        # Synthetic repo tests for prerelease match, tag mismatch, bad tag, and manifest/dep drift.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "packages" / "pkl-wasm").mkdir(parents=True)
            (root / "packages" / "pkl-napi").mkdir(parents=True)
            (root / "Cargo.toml").write_text(
                '[workspace.package]\nversion = "0.32.0-rc.1"\n\n'
                '[workspace.dependencies]\n'
                'pkl-runtime = { version = "0.32.0-rc.1", path = "crates/pkl-runtime" }\n',
                encoding="utf-8",
            )
            (root / "packages" / "pkl-wasm" / "package.json").write_text('{"version":"0.32.0-rc.1"}\n', encoding="utf-8")
            (root / "packages" / "pkl-napi" / "package.json").write_text('{"version":"0.32.0-rc.1"}\n', encoding="utf-8")

            ok = check_release_version.verify_versions(root, tag="v0.32.0-rc.1")
            self.assertEqual(ok["tag"], "0.32.0-rc.1")

            with self.assertRaises(ValueError):
                check_release_version.verify_versions(root, tag="v0.32.0")
            with self.assertRaises(ValueError):
                check_release_version.verify_versions(root, tag="0.32.0-rc.1")
            with self.assertRaises(ValueError):
                check_release_version.verify_versions(root, tag="v0.32.0+build.1")
            for tag in ("", " ", " v0.32.0-rc.1", "v0.32.0-rc.1\n"):
                with self.subTest(tag=tag), self.assertRaises(ValueError):
                    check_release_version.verify_versions(root, tag=tag)

            # Cargo accepts quoted keys and dependency subtables as well as inline tables.
            for dep in ("", "version = '0.31.0'", "version = '0.32.0-rc.1'"):
                (root / "Cargo.toml").write_text(
                    "[workspace.package]\nversion = '0.32.0-rc.1'\n"
                    "[workspace.dependencies.'pkl-runtime']\npath = './crates/pkl-runtime'\n" + dep,
                    encoding="utf-8",
                )
                if dep == "version = '0.32.0-rc.1'":
                    verified = check_release_version.verify_versions(root)
                    self.assertEqual(verified["Cargo.toml:[workspace.dependencies].pkl-runtime"], "0.32.0-rc.1")
                else:
                    with self.subTest(dep=dep), self.assertRaises(ValueError):
                        check_release_version.verify_versions(root)

            # Workspace internal dep version drift must fail loudly.
            (root / "Cargo.toml").write_text(
                '[workspace.package]\nversion = "0.32.0-rc.1"\n\n'
                '[workspace.dependencies]\n'
                'pkl-runtime = { version = "0.32.0", path = "crates/pkl-runtime" }\n',
                encoding="utf-8",
            )
            with self.assertRaises(ValueError):
                check_release_version.verify_versions(root)

            # Restoring Cargo.toml and drifting npm manifest must also fail loudly.
            (root / "Cargo.toml").write_text('[workspace.package]\nversion = "0.32.0-rc.1"\n', encoding="utf-8")
            (root / "packages" / "pkl-napi" / "package.json").write_text('{"version":"0.32.0"}\n', encoding="utf-8")
            with self.assertRaises(ValueError):
                check_release_version.verify_versions(root)

    def test_npm_bundle_checks_both_tarballs_before_publish(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            checksums = root / "SHA256SUMS.txt"

            def pack(name, version="1.0.0", package=None):
                path = root / f"openedges-{name}-1.0.0.tgz"
                data = json.dumps({"name": package or f"@openedges/{name}", "version": version}).encode()
                with tarfile.open(path, "w:gz") as archive:
                    entry = tarfile.TarInfo("package/package.json")
                    entry.size = len(data)
                    archive.addfile(entry, io.BytesIO(data))
                return f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n"

            wasm, napi = pack("pkl-wasm"), pack("pkl-napi")
            checksums.write_text(napi + wasm, encoding="utf-8")
            check_release_version.verify_npm_bundle(root, "1.0.0")
            for rows in (wasm * 2, napi, napi + wasm * 2, wasm + "0" * 64 + napi[64:]):
                checksums.write_text(rows, encoding="utf-8")
                with self.assertRaises(ValueError):
                    check_release_version.verify_npm_bundle(root, "1.0.0")
            for kwargs in ({"version": "1.0.1"}, {"package": "@openedges/pkl-wasm"}):
                checksums.write_text(wasm + pack("pkl-napi", **kwargs), encoding="utf-8")
                with self.assertRaises(ValueError):
                    check_release_version.verify_npm_bundle(root, "1.0.0")

    def test_npm_retry_requires_identical_registry_bytes_or_explicit_absence(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp) / "a.tgz"
            archive.write_bytes(b"already published")
            packages = {"@scope/a@1.0.0": archive, "@scope/b@1.0.0": Path(tmp) / "b.tgz"}
            integrity = "sha512-" + base64.b64encode(hashlib.sha512(archive.read_bytes()).digest()).decode()
            existing = subprocess.CompletedProcess([], 0, json.dumps(integrity).encode())
            absent = subprocess.CompletedProcess([], 1, b'{"error":{"code":"E404"}}')
            with patch("subprocess.run", side_effect=[existing, absent]) as view:
                self.assertEqual(check_release_version.pending_npm_packages(packages), [Path(tmp) / "b.tgz"])
                self.assertEqual(view.call_args.args[0], ["npm", "view", "@scope/b@1.0.0", "dist.integrity", "--json"])
            archive.write_bytes(b"different release")
            for response in (existing, subprocess.CompletedProcess([], 1, b'{"error":{"code":"E503"}}'),
                             subprocess.CompletedProcess([], 0, b"")):
                with self.subTest(response=response), patch("subprocess.run", return_value=response):
                    with self.assertRaises(ValueError):
                        check_release_version.pending_npm_packages(packages)

    def test_packed_addons_match_the_smoke_tested_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "napi.tgz"
            files = [("one.node", b"alpha"), ("two.node", b"beta")]
            expected = {key: hashlib.sha256(data).hexdigest() for key, data in files}

            def pack(rows):
                with tarfile.open(path, "w:gz") as archive:
                    for key, data in rows:
                        entry = tarfile.TarInfo(f"package/native/{key}")
                        entry.size = len(data)
                        archive.addfile(entry, io.BytesIO(data))

            pack(reversed(files))
            check_release_version.verify_napi_addons(path, expected)
            for rows in (files[:1], files + files[:1], files + [("extra.node", b"x")],
                         [files[0], ("two.node", b"alpha")]):
                pack(rows)
                with self.assertRaises(ValueError):
                    check_release_version.verify_napi_addons(path, expected)

    def test_render_homebrew_formula_validates_checksums_and_ruby_syntax(self) -> None:
        archives = [
            "pkl-darwin-arm64.tar.gz",
            "pkldoc-darwin-arm64.tar.gz",
            "pkl-darwin-x64.tar.gz",
            "pkldoc-darwin-x64.tar.gz",
            "pkl-linux-arm64-gnu.tar.gz",
            "pkldoc-linux-arm64-gnu.tar.gz",
            "pkl-linux-x64-gnu.tar.gz",
            "pkldoc-linux-x64-gnu.tar.gz",
            "pkl-win32-x64.zip",
        ]
        checksum_lines = [f"{str(idx) * 64}  {name}" for idx, name in enumerate(archives, start=1)]
        parsed = render_homebrew_formula.parse_checksums("\n".join(checksum_lines) + "\n")
        formula = render_homebrew_formula.render_formula(
            version="0.32.0-rc.1",
            tag="v0.32.0-rc.1",
            checksums=parsed,
            repo="openedges/pkl-rs",
        )
        self.assertIn('class PklRs < Formula', formula)
        self.assertIn('version "0.32.0-rc.1"', formula)
        self.assertIn('license "Apache-2.0"', formula)
        self.assertIn('conflicts_with "pkl"', formula)
        self.assertIn('releases/download/v0.32.0-rc.1/pkl-darwin-arm64.tar.gz', formula)
        self.assertIn('releases/download/v0.32.0-rc.1/pkldoc-linux-x64-gnu.tar.gz', formula)
        self.assertIn('generate_completions_from_executable', formula)
        self.assertIn('prefix.install "LICENSE", "NOTICE", "THIRD-PARTY-NOTICES.md"', formula)

        # Reject version/tag mismatch or missing archive digest.
        with self.assertRaises(ValueError):
            render_homebrew_formula.render_formula(
                version="0.32.0-rc.1",
                tag="v0.32.0",
                checksums=parsed,
            )
        incomplete = dict(parsed)
        del incomplete["pkldoc-darwin-arm64.tar.gz"]
        with self.assertRaises(ValueError):
            render_homebrew_formula.render_formula(
                version="0.32.0-rc.1",
                tag="v0.32.0-rc.1",
                checksums=incomplete,
            )

        ruby = shutil.which("ruby")
        if ruby:
            with tempfile.TemporaryDirectory() as tmp:
                rb_path = Path(tmp) / "pkl-rs.rb"
                rb_path.write_text(formula, encoding="utf-8")
                proc = subprocess.run([ruby, "-c", str(rb_path)], capture_output=True, text=True)
                self.assertEqual(proc.returncode, 0, proc.stderr)

    def test_protobuf_strict_suite_matches_testing_contract(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            steps = local_verify.build_suite_steps(
                "protobuf-strict",
                python_exe=sys.executable,
                out_root=Path(tmp),
            )
            self.assertEqual(len(steps), 1)
            step = steps[0]
            self.assertIn("java04_strict_full_compatibility_gate", step.command)
            self.assertIn("--ignored", step.command)
            self.assertIn("--exact", step.command)
            self.assertIn("--test-threads=1", step.command)
            self.assertIsNotNone(step.env_overrides)
            self.assertIn("PKL_PROTOBUF_CAPTURE_DIR", step.env_overrides or {})

    def test_local_verify_full_and_full_strict_plan_complete_m0_through_m7_and_packages(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out_root = Path(tmp) / "out"
            selected = local_verify.resolve_suite_selection([], "full-strict", include_historical_tests=True)
            self.assertEqual(
                selected,
                [
                    "workspace",
                    "manifests",
                    "platform-js-tests",
                    "packages",
                    "m0",
                    "m1",
                    "m2",
                    "m3",
                    "m4",
                    "m5",
                    "m6",
                    "m7-fuzz",
                    "m7-soak",
                    "m7-bench",
                    "m7-js",
                    "m7-release",
                    "py-historical",
                ],
            )
            summary = local_verify.run_suites(
                selected,
                out_root=out_root,
                dry_run=True,
                full_corpus=True,
                baseline="both",
                strict_bench=True,
                all_soak_targets=True,
                local_checkpoint=True,
            )
            self.assertEqual(summary["overall_status"], "planned")
            self.assertEqual(summary["provenance"], "local-verification-environment-not-hosted-ci")
            self.assertFalse(out_root.exists(), "dry-run must not create output dirs")
            suite_map = {row["suite"]: row for row in summary["suites"]}

            # Manifests suite runs all active Python unit tests.
            manifest_steps = {s["name"]: s["command"] for s in suite_map["manifests"]["steps"]}
            self.assertIn("tools/tests/test_m1_platforms.py", manifest_steps["unit-tests-all-active-python"])
            self.assertIn("tools/tests/test_m2_language.py", manifest_steps["unit-tests-all-active-python"])

            # Packages suite covers Wasm gzip check, N-API run + pack-install, and CLI smoke.
            pkg_steps = [s["name"] for s in suite_map["packages"]["steps"]]
            self.assertIn("check-wasm-gzip-budget", pkg_steps)
            self.assertIn("test-wasm-pkg", pkg_steps)
            self.assertIn("test-napi-pkg", pkg_steps)
            self.assertIn("test-napi-pack-install", pkg_steps)

            # M0 includes Java replay comparison; M1 includes Graal archive check-report.
            m0_steps = [s["name"] for s in suite_map["m0"]["steps"]]
            self.assertIn("compat-compare-java-replay", m0_steps)
            m1_steps = [s["name"] for s in suite_map["m1"]["steps"]]
            self.assertIn("m1-graal-check-report", m1_steps)

            # M2 full verify, M4 all-5 Pantry, M7 strict benchmark, and M7 release wiring.
            self.assertIn("m2-verify-full", [s["name"] for s in suite_map["m2"]["steps"]])
            self.assertIn("m4-differential-all5", [s["name"] for s in suite_map["m4"]["steps"]])
            self.assertIn("m7-soak-verify-strict", [s["name"] for s in suite_map["m7-soak"]["steps"]])
            self.assertIn("m7-bench-verify-strict", [s["name"] for s in suite_map["m7-bench"]["steps"]])
            rel_cmd = suite_map["m7-release"]["steps"][0]["command"]
            self.assertIn("--benchmark-dir", rel_cmd)
            self.assertIn("--soak-dir", rel_cmd)
            self.assertIn("--fuzz-dir", rel_cmd)
            self.assertIn("--local-checkpoint", rel_cmd)

    def test_local_verify_rejects_unknown_suite_and_empty_selection(self) -> None:
        with self.assertRaises(ValueError):
            local_verify.resolve_suite_selection(["does-not-exist"], None)
        with self.assertRaises(ValueError):
            local_verify.resolve_suite_selection([], None)
        self.assertEqual(local_verify.main(["--suite", "bogus"]), 2)

    def test_local_verify_preserves_failure_honestly_in_summary_json(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            out_root = Path(tmp) / "verify-run"
            # Run m7-release against an empty dir: must fail honestly and write summary.json.
            summary = local_verify.run_suites(
                ["m7-release"],
                out_root=out_root,
                dry_run=False,
                release_dir=Path(tmp) / "empty-release-dir",
            )
            self.assertEqual(summary["overall_status"], "fail")
            self.assertEqual(summary["suites"][0]["status"], "fail")
            self.assertTrue((out_root / "summary.json").is_file())
            stored = json.loads((out_root / "summary.json").read_text(encoding="utf-8"))
            self.assertEqual(stored["overall_status"], "fail")


if __name__ == "__main__":
    unittest.main()
