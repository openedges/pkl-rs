#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Verify release version lockstep across Cargo.toml, npm packages, and Git tags.

Checks that:
1. Root `Cargo.toml` (`[workspace.package].version`),
   `packages/pkl-wasm/package.json` (`version`), and
   `packages/pkl-napi/package.json` (`version`) all declare valid SemVer and
   match each other identically.
2. When `--tag` is given (e.g. `v0.32.0`, `v0.32.0-rc.1`, or `refs/tags/v0.32.0`),
   the tag obeys `^v<MAJOR>.<MINOR>.<PATCH>(-<prerelease>)?$` and its version
   exactly matches every package manifest.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]

SEMVER_RE = re.compile(
    r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(?:-((?:0|[1-9][0-9]*|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*)"
    r"(?:\.(?:0|[1-9][0-9]*|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*))*))?$"
)


def parse_npm_version(package_json_path: Path) -> str:
    data = json.loads(package_json_path.read_text(encoding="utf-8"))
    version = data.get("version")
    if not isinstance(version, str) or not version:
        raise ValueError(f"Missing string `version` in {package_json_path}")
    return version


def normalize_tag(raw_tag: str) -> str:
    tag = raw_tag.removeprefix("refs/tags/")
    if not tag.startswith("v"):
        raise ValueError(f"Release tag must start with 'v' (got {raw_tag!r})")
    version = tag[1:]
    if not SEMVER_RE.fullmatch(version):
        raise ValueError(
            f"Release tag {raw_tag!r} must match vMAJOR.MINOR.PATCH[-prerelease] "
            "(build metadata '+' is not allowed in release tags)"
        )
    return version


def verify_napi_addons(archive: Path, expected: dict[str, str]) -> None:
    """Match the packed addons to the native artifacts exercised by the platform jobs."""
    pending = {f"package/native/{name}": digest for name, digest in expected.items()}
    with tarfile.open(archive, "r|gz") as package:
        for member in package:
            if not member.name.endswith(".node"):
                continue
            digest = pending.pop(member.name, None)
            if not member.isfile() or not digest:
                raise ValueError(f"Unexpected or duplicate addon in {archive.name}: {member.name}")
            if hashlib.file_digest(package.extractfile(member), "sha256").hexdigest() != digest:
                raise ValueError(f"Native addon mismatch in {archive.name}: {member.name}")
    if pending:
        raise ValueError(f"Missing addons in {archive.name}: {sorted(pending)}")


def verify_npm_bundle(bundle: Path, version: str) -> dict[str, Path]:
    """Check both tarballs before either is published, including on partial reruns."""
    lines = (bundle / "SHA256SUMS.txt").read_text(encoding="utf-8").splitlines()
    packages = {}
    for name in ("pkl-wasm", "pkl-napi"):
        archive = bundle / f"openedges-{name}-{version}.tgz"
        with archive.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        entries = [line.split() for line in lines if line.endswith(archive.name)]
        if entries != [[digest, archive.name]]:
            raise ValueError(f"Missing, duplicate or incorrect checksum for {archive.name}")
        with tarfile.open(archive, "r:gz") as package:
            manifests = [m for m in package if m.name == "package/package.json"]
            if len(manifests) != 1 or not manifests[0].isfile():
                raise ValueError(f"Expected one package.json in {archive.name}")
            metadata = json.loads(package.extractfile(manifests[0]).read())
        if not isinstance(metadata, dict) or (
            metadata.get("name"), metadata.get("version")
        ) != (f"@openedges/{name}", version):
            raise ValueError(f"Package name or version mismatch in {archive.name}")
        packages[f"@openedges/{name}@{version}"] = archive
    return packages


def pending_npm_packages(packages: dict[str, Path]) -> list[Path]:
    """Finish both registry checks before handing any files to npm publish."""
    pending = []
    for spec, archive in packages.items():
        view = subprocess.run(
            ["npm", "view", spec, "dist.integrity", "--json"],
            capture_output=True, timeout=120,
        )
        metadata = json.loads(view.stdout)
        if view.returncode:
            error = metadata.get("error") if isinstance(metadata, dict) else None
            if not isinstance(error, dict) or error.get("code") != "E404":
                raise ValueError(f"npm registry lookup failed for {spec}")
            pending.append(archive)
            continue
        with archive.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha512").digest()
        if metadata != "sha512-" + base64.b64encode(digest).decode("ascii"):
            raise ValueError(f"npm integrity mismatch for {spec}")
    return pending


def verify_versions(root: Path = ROOT, tag: str | None = None) -> dict[str, str]:
    workspace = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8")).get("workspace", {})
    cargo_version = workspace.get("package", {}).get("version")
    internal_dep_versions = {}
    for name, dep in workspace.get("dependencies", {}).items():
        if not isinstance(dep, dict) or "path" not in dep:
            continue
        if not isinstance(dep["path"], str):
            raise ValueError(f"Invalid workspace dependency path for {name!r}")
        if not Path(dep["path"]).is_relative_to("crates"):
            continue
        if "version" not in dep:
            raise ValueError(f"Workspace internal dependency {name!r} must declare an explicit version")
        internal_dep_versions[f"Cargo.toml:[workspace.dependencies].{name}"] = dep["version"]
    wasm_version = parse_npm_version(root / "packages" / "pkl-wasm" / "package.json")
    napi_version = parse_npm_version(root / "packages" / "pkl-napi" / "package.json")

    versions = {
        "Cargo.toml": cargo_version,
        **internal_dep_versions,
        "packages/pkl-wasm/package.json": wasm_version,
        "packages/pkl-napi/package.json": napi_version,
    }

    for path_label, ver in versions.items():
        if not isinstance(ver, str) or not SEMVER_RE.fullmatch(ver):
            raise ValueError(f"Invalid SemVer in {path_label}: {ver!r}")

    distinct = set(versions.values())
    if len(distinct) != 1:
        details = ", ".join(f"{k}={v}" for k, v in versions.items())
        raise ValueError(f"Package version mismatch across manifests: {details}")

    unified = cargo_version
    if tag is not None:
        tag_version = normalize_tag(tag)
        if tag_version != unified:
            raise ValueError(
                f"Release tag {tag!r} (version {tag_version}) does not match "
                f"manifest version {unified}"
            )
        versions["tag"] = tag_version
    return versions


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="Repository root directory (defaults to repo root)",
    )
    parser.add_argument(
        "--tag",
        default=None,
        help="Optional Git release tag (e.g. v0.32.0, v0.32.0-rc.1, or refs/tags/v0.32.0)",
    )
    parser.add_argument("--npm-bundle", type=Path, help="Verify npm release tarballs against SHA256SUMS.txt")
    parser.add_argument("--npm-pending", action="store_true",
                        help="Check npm registry integrity and print only unpublished tarball paths")
    args = parser.parse_args(argv)
    if args.npm_pending and args.npm_bundle is None:
        parser.error("--npm-pending requires --npm-bundle")
    try:
        result = verify_versions(root=args.root, tag=args.tag)
        if args.npm_bundle is not None:
            packages = verify_npm_bundle(args.npm_bundle, result["Cargo.toml"])
            if args.npm_pending:
                for archive in pending_npm_packages(packages):
                    print(archive)
                return 0
    except (OSError, ValueError, tarfile.TarError, subprocess.TimeoutExpired) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1
    print(json.dumps({"status": "ok", "versions": result}, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
