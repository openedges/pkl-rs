#!/usr/bin/env python3
"""Bootstrap and verify the development-only Pkl JVM oracle (Python stdlib only)."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile


# Stack overflow diagnostics expose JIT decisions and thread stack size. Only
# M2 expression and ordered class probes use this profile, never benchmarks.
M2_STACK_OPTIONS = ("-Xint", "-Xss2m", "-XX:MaxJavaStackTraceDepth=1024")


def m2_stack_candidate_options(metadata):
    props = metadata.get("jdk", {}).get("properties", {})
    if (props.get("os.name"), props.get("os.arch"), props.get("java.runtime.version")) == (
            "Mac OS X", "aarch64", "21.0.13.1+2-LTS"):
        return ["--temurin-xint"]
    return []


class OracleError(RuntimeError):
    """The requested pinned oracle cannot be verified."""


def sha256(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def read_properties(data):
    result = {}
    for line in data.splitlines():
        if not line or line.startswith("#"):
            continue
        if "=" not in line:
            raise OracleError("invalid key=value metadata")
        key, value = line.split("=", 1)
        if key in result:
            raise OracleError(f"duplicate metadata key: {key}")
        result[key] = value
    return result


def _run(command, **kwargs):
    try:
        return subprocess.run(command, capture_output=True, timeout=60, **kwargs)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise OracleError(f"cannot execute {command[0]}: {error}") from error


def verify_sources(root, lock):
    refs = read_properties((root / "references.lock").read_text(encoding="utf-8"))
    source = lock["source"]
    expected = {
        "baseline.pkl": lock["version"],
        "pkl.path": source["path"],
        "pkl.revision": source["revision"],
        "pkl.version": lock["version"],
        "pkl.url": source["url"],
    }
    if any(refs.get(key) != value for key, value in expected.items()):
        raise OracleError("references.lock disagrees with oracle.lock.json")
    checkout = root / source["path"]
    git_env = {"PATH": os.defpath, "LC_ALL": "C"}
    head = _run(["git", "-C", str(checkout), "rev-parse", "HEAD"], env=git_env)
    if head.returncode or head.stdout.decode().strip() != source["revision"]:
        raise OracleError("Pkl source checkout is missing or at the wrong revision")
    gitlink = _run(["git", "-C", str(root), "ls-files", "--stage", "--", source["path"]], env=git_env)
    if gitlink.returncode or gitlink.stdout != f"160000 {source['revision']} 0\t{source['path']}\n".encode():
        raise OracleError("Pkl gitlink disagrees with oracle source revision")
    dirty = _run(["git", "-C", str(checkout), "status", "--porcelain", "--untracked-files=all"], env=git_env)
    if dirty.returncode or dirty.stdout:
        raise OracleError("Pkl reference checkout is dirty")
    for path, expected_hash in source["metadata_sha256"].items():
        if sha256(checkout / path) != expected_hash:
            raise OracleError(f"Pkl source metadata checksum mismatch: {path}")


def verify_artifact(path, lock):
    artifact = lock["artifact"]
    if not path.is_file():
        raise OracleError(f"oracle artifact missing: {path}; run tools/oracle.py fetch")
    if sha256(path) != artifact["sha256"]:
        raise OracleError(f"oracle artifact checksum mismatch: {path}")
    try:
        with zipfile.ZipFile(path) as archive:
            release = read_properties(archive.read("org/pkl/core/Release.properties").decode("utf-8"))
            for entry in ("org/pkl/cli/Main.class", "org/pkl/core/Evaluator.class", "org/pkl/server/Server.class"):
                archive.getinfo(entry)
    except (OSError, KeyError, zipfile.BadZipFile, UnicodeError) as error:
        raise OracleError(f"invalid oracle archive: {error}") from error
    if release.get("version") != lock["version"] or release.get("commitId") != artifact["commit_id"]:
        raise OracleError("oracle embedded release metadata disagrees with lock")
    return release


def fetch_artifact(path, lock):
    # Never silently replace an existing corrupt artifact.
    if path.exists():
        verify_artifact(path, lock)
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as output:
            temporary = Path(output.name)
            with urllib.request.urlopen(lock["artifact"]["url"], timeout=60) as response:
                if not response.geturl().startswith("https://"):
                    raise OracleError("oracle download redirected outside HTTPS")
                shutil.copyfileobj(response, output)
        verify_artifact(temporary, lock)
        temporary.replace(path)
    except (OSError, ValueError) as error:
        raise OracleError(f"oracle download failed: {error}") from error
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def deterministic_environment(root):
    """Return an allowlist, never inherited secrets or Java option injection."""
    cache = root / ".cache/oracle"
    for name in ("home", "tmp", "packages"):
        (cache / name).mkdir(parents=True, exist_ok=True)
    return {
        "PATH": os.defpath,
        "HOME": str(cache / "home"),
        "TMPDIR": str(cache / "tmp"),
        "TMP": str(cache / "tmp"),
        "TEMP": str(cache / "tmp"),
        "LC_ALL": "C",
        "LANG": "C",
        "TZ": "UTC",
        "TERM": "dumb",
        "NO_COLOR": "1",
        "COLUMNS": "80",
    }


def verify_java(java, lock, environment):
    identity = _run([str(java), "-XshowSettings:properties", "-version"], env=environment)
    if identity.returncode:
        raise OracleError("Java identity command failed")
    properties = dict(re.findall(r"^\s+([\w.]+) = (.*)$", identity.stderr.decode("utf-8"), re.MULTILINE))
    allow_patch = os.environ.get("PKL_ALLOW_LOCAL_JDK") == "1"
    exact_jdk_lock_match = True
    for key, expected in lock["jdk"]["properties"].items():
        actual = properties.get(key)
        if actual != expected:
            if allow_patch and properties.get("java.vendor") == "Eclipse Adoptium" and actual and actual.startswith("21.0."):
                exact_jdk_lock_match = False
                continue
            raise OracleError(f"Java identity mismatch: {key}: expected {expected!r}, got {actual!r}")
    home = Path(properties["java.home"])
    modules_path = home / "lib/modules"
    release_path = home / "release"
    return {
        "executable": str(java),
        "executable_sha256": sha256(java) if Path(java).is_file() else None,
        "runtime_modules_sha256": sha256(modules_path) if modules_path.is_file() else None,
        "release_sha256": sha256(release_path) if release_path.is_file() else None,
        "exact_jdk_lock_match": exact_jdk_lock_match,
        "properties": {key: properties[key] for key in (
            "java.vendor", "java.version", "java.runtime.version", "java.vm.name",
            "java.vm.version", "java.home", "os.name", "os.arch", "os.version",
        )},
        "version_stdout_hex": identity.stdout.hex(),
        "version_stderr_hex": identity.stderr.hex(),
    }


def ensure_performance_jdk(root, lock, fetch):
    configuration = lock["performance_jdk"]
    target = f"{platform.system()}-{platform.machine()}"
    if target not in configuration["distributions"]:
        raise OracleError(f"performance JDK distribution is not pinned for {target}")
    distribution = configuration["distributions"][target]
    cache = root / ".cache/oracle"
    archive = cache / distribution["filename"]
    java = cache / distribution["java_path"]
    if fetch:
        cache.mkdir(parents=True, exist_ok=True)
        if not archive.exists():
            temporary = None
            try:
                with tempfile.NamedTemporaryFile(dir=cache, delete=False) as output:
                    temporary = Path(output.name)
                    with urllib.request.urlopen(distribution["url"], timeout=60) as response:
                        shutil.copyfileobj(response, output)
                if sha256(temporary) != distribution["sha256"]:
                    raise OracleError("performance JDK archive checksum mismatch")
                temporary.replace(archive)
            finally:
                if temporary:
                    temporary.unlink(missing_ok=True)
        if sha256(archive) != distribution["sha256"]:
            raise OracleError("performance JDK archive checksum mismatch")
        if not java.exists():
            with tarfile.open(archive, "r:gz") as bundle:
                for member in bundle.getmembers():
                    path = Path(member.name)
                    if path.is_absolute() or ".." in path.parts:
                        raise OracleError("unsafe performance JDK archive path")
                    if member.issym() or member.islnk():
                        link = Path(member.linkname)
                        parent = (cache / path).parent if member.issym() else cache
                        if link.is_absolute() or not (parent / link).resolve().is_relative_to(cache):
                            raise OracleError("unsafe performance JDK archive link")
                # Explicit validation above also supports Python versions without filters.
                if hasattr(tarfile, "data_filter"):
                    bundle.extractall(cache, filter="data")
                else:
                    bundle.extractall(cache)
    if not archive.is_file() or sha256(archive) != distribution["sha256"]:
        raise OracleError("performance JDK archive missing/corrupt; run fetch --profile performance")
    if not java.is_file():
        raise OracleError("performance JDK executable missing; run fetch --profile performance")
    for relative, expected_hash in distribution["runtime_sha256"].items():
        if sha256(java.parent.parent / relative) != expected_hash:
            raise OracleError(f"performance JDK runtime checksum mismatch: {relative}")
    return java.resolve(), configuration, distribution


def _cached_reference_jdk_candidates(root, lock):
    """Locate cached reference JDK executables under `<root>/.cache/oracle/`."""
    cache = Path(root) / ".cache/oracle"
    if not cache.is_dir():
        return []
    exe_names = ("java.exe", "java") if os.name == "nt" else ("java",)
    expected_version = (lock.get("jdk") or {}).get("properties", {}).get("java.version")
    patterns = []
    if expected_version:
        for exe in exe_names:
            patterns.extend(
                (
                    f"temurin-{expected_version}/*/Contents/Home/bin/{exe}",
                    f"temurin-{expected_version}/*/bin/{exe}",
                    f"temurin-{expected_version}/Contents/Home/bin/{exe}",
                    f"temurin-{expected_version}/bin/{exe}",
                )
            )
    for exe in exe_names:
        patterns.extend(
            (
                f"temurin-*/*/Contents/Home/bin/{exe}",
                f"temurin-*/*/bin/{exe}",
                f"temurin-*/Contents/Home/bin/{exe}",
                f"temurin-*/bin/{exe}",
                f"jdk-*/Contents/Home/bin/{exe}",
                f"jdk-*/bin/{exe}",
            )
        )
    seen = set()
    candidates = []
    for pattern in patterns:
        try:
            matches = sorted(cache.glob(pattern), reverse=True)
        except OSError:
            continue
        for path in matches:
            try:
                if not path.is_file() or not os.access(str(path), os.X_OK):
                    continue
                resolved = path.resolve()
            except OSError:
                continue
            if resolved not in seen:
                seen.add(resolved)
                candidates.append(resolved)
    return candidates


def ensure_oracle(root, fetch=False, profile="reference"):
    """Verify source, artifact and Java identity; return JSON-compatible provenance.

    `command` is the complete prefix ending in org.pkl.cli.Main. Callers append
    CLI arguments and execute with `environment` and an explicit working directory.
    No network access occurs unless fetch=True and the artifact is absent.
    """
    root = Path(root).resolve()
    lock_path = root / "oracle.lock.json"
    lock = json.loads(lock_path.read_text(encoding="utf-8"))
    if lock.get("schema") != 1:
        raise OracleError("unsupported oracle lock schema")
    verify_sources(root, lock)
    artifact = root / ".cache/oracle" / lock["artifact"]["filename"]
    if fetch:
        fetch_artifact(artifact, lock)
    release = verify_artifact(artifact, lock)
    if profile not in ("reference", "performance"):
        raise OracleError(f"unknown oracle profile: {profile}")
    jdk_lock = lock
    distribution = None
    environment = deterministic_environment(root)
    if profile == "performance":
        executable, configuration, distribution = ensure_performance_jdk(root, lock, fetch)
        jdk_lock = {"jdk": configuration}
        java = Path(executable).expanduser().resolve()
        identity = verify_java(java, jdk_lock, environment)
    else:
        configured = (os.environ.get("PKL_ORACLE_JAVA") or "").strip()
        if configured:
            java = Path(configured).expanduser().resolve()
            identity = verify_java(java, jdk_lock, environment)
        else:
            candidates = []
            path_java = shutil.which("java")
            if path_java:
                try:
                    candidates.append(Path(path_java).expanduser().resolve())
                except OSError:
                    pass
            candidates.extend(_cached_reference_jdk_candidates(root, lock))
            seen = set()
            unique_candidates = []
            for cand in candidates:
                if cand not in seen:
                    seen.add(cand)
                    unique_candidates.append(cand)
            if not unique_candidates:
                raise OracleError("Java unavailable; set PKL_ORACLE_JAVA to the pinned JDK executable")
            java = None
            identity = None
            last_error = None
            for cand in unique_candidates:
                try:
                    identity = verify_java(cand, jdk_lock, environment)
                    java = cand
                    break
                except (OracleError, OSError) as error:
                    last_error = error
            if java is None or identity is None:
                if isinstance(last_error, OracleError):
                    raise last_error
                raise OracleError(f"Java identity command failed: {last_error}") from last_error
    if distribution:
        identity["distribution"] = distribution
    options = lock["jvm_options"] + (configuration.get("jvm_options", []) if profile == "performance" else []) + [
        f"-Duser.home={environment['HOME']}",
        f"-Djava.io.tmpdir={environment['TMPDIR']}",
    ]
    command = [str(java), *options, "-cp", str(artifact), "org.pkl.cli.Main"]
    version = _run([*command, "--version"], env=environment, cwd=root)
    if version.returncode or version.stderr or not version.stdout.startswith(f"Pkl {lock['version']} (".encode()):
        raise OracleError("oracle runtime version check failed")
    if profile == "performance":
        probe_command = [str(java), *options, "-cp", str(artifact), str(root / "tools/OracleRuntimeProbe.java")]
        probe = _run(probe_command, env=environment, cwd=root)
        if probe.returncode or probe.stderr or probe.stdout != (configuration["truffle_runtime_name"] + "\n").encode():
            raise OracleError("optimizing Truffle runtime probe failed")
        identity["optimizing_runtime_probe"] = {"command": probe_command,
            "stdout_hex": probe.stdout.hex(), "stderr_hex": probe.stderr.hex(),
            "source_sha256": sha256(root / "tools/OracleRuntimeProbe.java")}
    return {
        "schema": 1,
        "profile": profile,
        "version": lock["version"],
        "lock_sha256": sha256(lock_path),
        "source": lock["source"],
        "artifact": str(artifact),
        "artifact_sha256": lock["artifact"]["sha256"],
        "artifact_url": lock["artifact"]["url"],
        "release": release,
        "java": str(java),
        "jdk": identity,
        "exact_jdk_lock_match": identity.get("exact_jdk_lock_match", True),
        "command": command,
        "environment": environment,
        "platform": platform.platform(),
        "version_stdout_hex": version.stdout.hex(),
        "version_stderr_hex": version.stderr.hex(),
    }


def verify_native_binary(path, spec, label):
    if not path.is_file():
        raise OracleError(
            f"native-image {label} binary missing: {path}; run tools/oracle.py fetch --profile native-image"
        )
    actual_bytes = path.stat().st_size
    if actual_bytes != spec["bytes"]:
        raise OracleError(
            f"native-image {label} size mismatch: expected {spec['bytes']}, got {actual_bytes} ({path})"
        )
    actual_sha = sha256(path)
    if actual_sha != spec["sha256"]:
        raise OracleError(
            f"native-image {label} checksum mismatch: expected {spec['sha256']}, got {actual_sha} ({path})"
        )
    if not os.access(path, os.X_OK):
        raise OracleError(f"native-image {label} binary is not executable: {path}")


def fetch_native_binary(path, spec, label):
    # Never silently replace an existing corrupt binary.
    if path.exists():
        verify_native_binary(path, spec, label)
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as output:
            temporary = Path(output.name)
            with urllib.request.urlopen(spec["url"], timeout=120) as response:
                if not response.geturl().startswith("https://"):
                    raise OracleError(f"native-image {label} download redirected outside HTTPS")
                shutil.copyfileobj(response, output)
        temporary.chmod(0o755)
        verify_native_binary(temporary, spec, label)
        temporary.replace(path)
    except (OSError, ValueError) as error:
        raise OracleError(f"native-image {label} download failed: {error}") from error
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def ensure_native_image_oracle(root, fetch=False, target=None):
    """Verify official Apple Pkl native-image binaries (pkl & pkldoc); return provenance.

    Supports explicit overrides via `PKL_ORACLE_NATIVE_PKL` and `PKL_ORACLE_NATIVE_PKLDOC`,
    falling back to `.cache/oracle/<cache_subdir>/<filename>`. Always enforces exact byte size,
    SHA-256, and `--version` identity against `oracle.lock.json`.
    """
    root = Path(root).resolve()
    lock_path = root / "oracle.lock.json"
    lock = json.loads(lock_path.read_text(encoding="utf-8"))
    if lock.get("schema") != 1:
        raise OracleError("unsupported oracle lock schema")
    verify_sources(root, lock)
    native_cfg = lock.get("native_image")
    if not isinstance(native_cfg, dict) or not isinstance(native_cfg.get("distributions"), dict):
        raise OracleError("oracle.lock.json is missing native_image distributions")
    target_key = target or f"{platform.system()}-{platform.machine()}"
    if target_key not in native_cfg["distributions"]:
        raise OracleError(f"native-image oracle is not pinned for {target_key}")
    dist = native_cfg["distributions"][target_key]
    cache_dir = root / ".cache/oracle" / dist["cache_subdir"]

    env_map = {
        "pkl": "PKL_ORACLE_NATIVE_PKL",
        "pkldoc": "PKL_ORACLE_NATIVE_PKLDOC",
    }
    resolved = {}
    for label in ("pkl", "pkldoc"):
        spec = dist[label]
        override = os.environ.get(env_map[label])
        if override:
            binary = Path(override).expanduser().resolve()
        else:
            binary = (cache_dir / spec["filename"]).resolve()
            if fetch:
                fetch_native_binary(binary, spec, label)
        verify_native_binary(binary, spec, label)
        resolved[label] = binary

    environment = deterministic_environment(root)
    version_meta = {}
    for label in ("pkl", "pkldoc"):
        spec = dist[label]
        binary = resolved[label]
        ver = _run([str(binary), "--version"], env=environment, cwd=root)
        prefix = spec["version_prefix"].encode("utf-8")
        suffix = spec["version_suffix"].encode("utf-8")
        if ver.returncode or ver.stderr or not (ver.stdout.startswith(prefix) and ver.stdout.endswith(suffix)):
            raise OracleError(f"native-image {label} runtime version check failed")
        version_meta[label] = {
            "executable": str(binary),
            "filename": spec["filename"],
            "url": spec["url"],
            "bytes": spec["bytes"],
            "sha256": spec["sha256"],
            "version_stdout_hex": ver.stdout.hex(),
            "version_stderr_hex": ver.stderr.hex(),
        }

    return {
        "schema": 1,
        "profile": "native-image",
        "version": lock["version"],
        "target": target_key,
        "lock_sha256": sha256(lock_path),
        "source": lock["source"],
        "exact_native_image_lock_match": True,
        "pkl": version_meta["pkl"],
        "pkldoc": version_meta["pkldoc"],
        "command": [str(resolved["pkl"])],
        "pkldoc_command": [str(resolved["pkldoc"])],
        "environment": environment,
        "platform": platform.platform(),
    }


def smoke(root, metadata):
    """Record raw successful/error executions and exact replay, not Rust compatibility."""
    destination = root / "target/m0/oracle"
    if metadata.get("profile") in ("performance", "native-image"):
        destination /= metadata["profile"]
    work = destination / "work"
    work.mkdir(parents=True, exist_ok=True)
    inputs = {
        "success": b'answer = 42\nmessage = "oracle"\n',
        "error": b'answer = missingOracleSmokeName\n',
    }
    results = []
    for name, source in inputs.items():
        module = work / f"{name}.pkl"
        module.write_bytes(source)
        command = [*metadata["command"], "eval", "--no-project", "--color=never", module.name]
        first = _run(command, cwd=work, env=metadata["environment"])
        second = _run(command, cwd=work, env=metadata["environment"])
        for suffix, value in (("stdout.bin", first.stdout), ("stderr.bin", first.stderr)):
            (destination / f"{name}.{suffix}").write_bytes(value)
        replay_equal = (first.returncode, first.stdout, first.stderr) == (second.returncode, second.stdout, second.stderr)
        if name == "success":
            valid = first.returncode == 0 and first.stdout == inputs["success"] and first.stderr == b""
        else:
            valid = first.returncode == 1 and first.stdout == b"" and bool(first.stderr)
        results.append({"case_id": f"oracle-smoke-{name}", "command": command,
                        "cwd": str(work), "input_sha256": sha256(module),
                        "exit_code": first.returncode, "stdout_sha256": hashlib.sha256(first.stdout).hexdigest(),
                        "stderr_sha256": hashlib.sha256(first.stderr).hexdigest(),
                        "replay_equal": replay_equal, "passed": valid and replay_equal})
    scope = (
        "Official Apple Pkl native-image oracle bootstrap and exact replay only"
        if metadata.get("profile") == "native-image"
        else "JVM oracle bootstrap and exact replay only"
    )
    report = {"oracle": metadata, "scope": scope, "results": results}
    (destination / "smoke.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if not all(result["passed"] for result in results):
        raise OracleError(f"oracle smoke failed; see {destination / 'smoke.json'}")
    return destination


_NODE_PROBE_CACHE = {}
_NODE_SEMVER_RE = re.compile(r"^v?(\d+)\.(\d+)\.(\d+)(?:-(.+))?$")
_DEFAULT_STANDARD_NODE_CANDIDATES = (
    "/opt/homebrew/bin/node",
    "/opt/homebrew/opt/node/bin/node",
    "/usr/local/bin/node",
    "/usr/local/opt/node/bin/node",
    "/usr/bin/node",
)


def _node_version_sort_key(version_name):
    match = _NODE_SEMVER_RE.match(version_name)
    if match:
        major, minor, patch = int(match.group(1)), int(match.group(2)), int(match.group(3))
        is_stable = 1 if match.group(4) is None else 0
        return (1, major, minor, patch, is_stable, version_name)
    return (0, -1, -1, -1, 0, version_name)


def _is_working_node_binary(candidate, env=None):
    """Verify `[candidate, '--version']` exits 0, caching by file identity + shim env."""
    if not candidate:
        return False
    cand_str = str(candidate)
    eff_env = os.environ if env is None else env
    try:
        if not os.path.isfile(cand_str) or not os.access(cand_str, os.X_OK):
            return False
        st = os.stat(cand_str)
    except OSError:
        return False
    cache_key = (
        cand_str,
        st.st_mtime_ns,
        st.st_size,
        eff_env.get("PATH", ""),
        eff_env.get("MISE_NODE_VERSION", ""),
        eff_env.get("ASDF_NODEJS_VERSION", ""),
    )
    cached = _NODE_PROBE_CACHE.get(cache_key)
    if cached is not None:
        return cached
    try:
        proc = subprocess.run(
            [cand_str, "--version"],
            env=dict(eff_env),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=5,
            check=False,
        )
        ok = proc.returncode == 0
    except (OSError, subprocess.SubprocessError):
        ok = False
    _NODE_PROBE_CACHE[cache_key] = ok
    return ok


def _scan_versioned_node_dir(base_dir):
    """Return candidate `node` binaries under `<base_dir>/*/bin/node` sorted by numeric semver descending."""
    entries = []
    try:
        children = list(Path(base_dir).iterdir())
    except OSError:
        return []
    exe_names = ("node.exe", "node") if os.name == "nt" else ("node",)
    for child in children:
        try:
            if not child.is_dir():
                continue
        except OSError:
            continue
        for rel_parts in (("bin", name) for name in exe_names):
            cand = child.joinpath(*rel_parts)
            try:
                if cand.is_file():
                    entries.append((_node_version_sort_key(child.name), str(cand)))
                    break
            except OSError:
                continue
        else:
            if os.name == "nt":
                cand = child / "node.exe"
                try:
                    if cand.is_file():
                        entries.append((_node_version_sort_key(child.name), str(cand)))
                except OSError:
                    pass
    entries.sort(key=lambda item: item[0], reverse=True)
    return [path for _, path in entries]


def resolve_node_binary(env=None, home=None, standard_candidates=None):
    """Locate a working Node.js binary, transparently falling back past unconfigured shims.

    Resolution order:
      1. Explicit `PKL_NODE_BIN` environment override (verified via `--version`; never silently bypassed).
      2. Working `node` on `PATH` via `shutil.which("node")` (returned untouched when `--version` exits 0).
      3. Version-manager & standard install fallbacks (`mise`, `nvm`, `asdf`, Homebrew/system paths),
         with versioned installs ordered by numeric semver descending and verified via `--version`.
    """
    eff_env = os.environ if env is None else env
    home_dir = Path(home) if home is not None else Path.home()

    override = (eff_env.get("PKL_NODE_BIN") or "").strip()
    if override:
        has_sep = os.sep in override or (os.altsep is not None and os.altsep in override)
        if has_sep:
            cand = os.path.abspath(os.path.expanduser(override))
        else:
            cand = shutil.which(override, path=eff_env.get("PATH"))
            if not cand:
                return None
        return cand if _is_working_node_binary(cand, env=eff_env) else None

    which_node = shutil.which("node") if env is None else shutil.which("node", path=eff_env.get("PATH"))
    if which_node and _is_working_node_binary(which_node, env=eff_env):
        return which_node

    fallback_candidates = []

    mise_roots = []
    if eff_env.get("MISE_DATA_DIR"):
        mise_roots.append(Path(eff_env["MISE_DATA_DIR"]).expanduser())
    if eff_env.get("XDG_DATA_HOME"):
        mise_roots.append(Path(eff_env["XDG_DATA_HOME"]).expanduser() / "mise")
    mise_roots.append(home_dir / ".local/share/mise")
    seen_roots = set()
    for root_dir in mise_roots:
        key = str(root_dir)
        if key in seen_roots:
            continue
        seen_roots.add(key)
        fallback_candidates.extend(_scan_versioned_node_dir(root_dir / "installs/node"))

    nvm_roots = []
    if eff_env.get("NVM_DIR"):
        nvm_roots.append(Path(eff_env["NVM_DIR"]).expanduser())
    nvm_roots.append(home_dir / ".nvm")
    seen_nvm = set()
    for root_dir in nvm_roots:
        key = str(root_dir)
        if key in seen_nvm:
            continue
        seen_nvm.add(key)
        fallback_candidates.extend(_scan_versioned_node_dir(root_dir / "versions/node"))

    fallback_candidates.extend(_scan_versioned_node_dir(home_dir / ".asdf/installs/nodejs"))

    std_list = _DEFAULT_STANDARD_NODE_CANDIDATES if standard_candidates is None else standard_candidates
    fallback_candidates.extend(str(p) for p in std_list)

    tried = set()
    if which_node:
        tried.add(which_node)
        try:
            tried.add(os.path.realpath(which_node))
        except OSError:
            pass

    for cand in fallback_candidates:
        if cand in tried:
            continue
        tried.add(cand)
        try:
            real = os.path.realpath(cand)
        except OSError:
            real = cand
        if real in tried and real != cand:
            continue
        tried.add(real)
        if _is_working_node_binary(cand, env=eff_env):
            return cand

    return None


def resolve_npm_binary(node_bin=None, env=None):
    """Return the `npm` binary paired with `node_bin`, falling back to `PATH`."""
    if node_bin:
        npm_name = "npm.cmd" if os.name == "nt" else "npm"
        sibling = Path(node_bin).parent / npm_name
        try:
            if sibling.is_file() and os.access(str(sibling), os.X_OK):
                return str(sibling)
        except OSError:
            pass
    eff_env = os.environ if env is None else env
    return shutil.which("npm") if env is None else shutil.which("npm", path=eff_env.get("PATH"))


def _prepend_bin_to_path(binary, base_env=None):
    env = dict(os.environ if base_env is None else base_env)
    if not binary:
        return env
    bin_path = Path(binary)
    if not bin_path.is_absolute():
        return env
    bin_dir = str(bin_path.parent)
    existing = env.get("PATH", "")
    parts = existing.split(os.pathsep) if existing else []
    if not parts or parts[0] != bin_dir:
        env["PATH"] = f"{bin_dir}{os.pathsep}{existing}" if existing else bin_dir
    return env


def node_subprocess_env(node_bin, base_env=None):
    """Return a copy of `base_env` with `Path(node_bin).parent` prepended to `PATH`."""
    return _prepend_bin_to_path(node_bin, base_env=base_env)


_CARGO_PROBE_CACHE = {}
_RUST_TOOLCHAIN_CHANNEL_RE = re.compile(r'^\s*channel\s*=\s*"([^"]+)"')
_RUST_TOOLCHAIN_SEMVER_RE = re.compile(r"^(\d+)\.(\d+)\.(\d+)(?:-(.+))?$")
_DEFAULT_STANDARD_CARGO_CANDIDATES = (
    "/opt/homebrew/bin/cargo",
    "/usr/local/bin/cargo",
    "/usr/bin/cargo",
)


def _read_pinned_rust_channel(root):
    """Read `[toolchain] channel = "..."` from `root / rust-toolchain.toml` if present."""
    if root is None:
        return None
    toolchain_file = Path(root) / "rust-toolchain.toml"
    try:
        text = toolchain_file.read_text(encoding="utf-8")
    except OSError:
        return None
    for line in text.splitlines():
        stripped = line.split("#", 1)[0]
        match = _RUST_TOOLCHAIN_CHANNEL_RE.match(stripped)
        if match:
            channel = match.group(1).strip()
            if channel:
                return channel
    return None


def _cargo_toolchain_sort_key(name):
    match = _RUST_TOOLCHAIN_SEMVER_RE.match(name)
    if match:
        major, minor, patch = int(match.group(1)), int(match.group(2)), int(match.group(3))
        return (1, major, minor, patch, name)
    return (0, -1, -1, -1, name)


def _is_working_cargo_binary(candidate, env=None, cwd=None):
    """Verify `[candidate, '--version']` exits 0, caching by file identity + toolchain env."""
    if not candidate:
        return False
    cand_str = str(candidate)
    eff_env = os.environ if env is None else env
    try:
        if not os.path.isfile(cand_str) or not os.access(cand_str, os.X_OK):
            return False
        st = os.stat(cand_str)
    except OSError:
        return False
    cwd_str = None
    if cwd is not None:
        try:
            if Path(cwd).is_dir():
                cwd_str = str(cwd)
        except OSError:
            cwd_str = None
    cache_key = (
        cand_str,
        st.st_mtime_ns,
        st.st_size,
        eff_env.get("PATH", ""),
        eff_env.get("RUSTUP_TOOLCHAIN", ""),
        eff_env.get("RUSTUP_HOME", ""),
        eff_env.get("CARGO_HOME", ""),
        eff_env.get("MISE_RUST_VERSION", ""),
        cwd_str or "",
    )
    cached = _CARGO_PROBE_CACHE.get(cache_key)
    if cached is not None:
        return cached
    try:
        proc = subprocess.run(
            [cand_str, "--version"],
            cwd=cwd_str,
            env=dict(eff_env),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=5,
            check=False,
        )
        ok = proc.returncode == 0
    except (OSError, subprocess.SubprocessError):
        ok = False
    _CARGO_PROBE_CACHE[cache_key] = ok
    return ok


def _scan_rustup_toolchains(rustup_home, channel_prefix=None):
    """Return candidate `cargo` binaries under `<rustup_home>/toolchains/*/bin/cargo` sorted descending."""
    toolchains_dir = Path(rustup_home) / "toolchains"
    try:
        children = list(toolchains_dir.iterdir())
    except OSError:
        return []
    exe_names = ("cargo.exe", "cargo") if os.name == "nt" else ("cargo",)
    entries = []
    for child in children:
        try:
            if not child.is_dir():
                continue
        except OSError:
            continue
        name = child.name
        if channel_prefix is not None and not (name == channel_prefix or name.startswith(channel_prefix + "-")):
            continue
        for exe in exe_names:
            cand = child / "bin" / exe
            try:
                if cand.is_file():
                    entries.append((_cargo_toolchain_sort_key(name), str(cand)))
                    break
            except OSError:
                continue
    entries.sort(key=lambda item: item[0], reverse=True)
    return [path for _, path in entries]


def resolve_cargo_binary(root=None, env=None, home=None, standard_candidates=None):
    """Locate a working Cargo binary, transparently falling back past unconfigured shims.

    Resolution order:
      1. Explicit `PKL_CARGO_BIN` environment override (verified via `--version`; never silently bypassed).
      2. Working `cargo` on `PATH` via `shutil.which("cargo")` (returned untouched when `--version` exits 0).
      3. `CARGO_HOME/bin/cargo` & `~/.cargo/bin/cargo` (rustup proxy honoring `rust-toolchain.toml` and
         configuring toolchain library paths), then pinned rustup toolchain matching `root / rust-toolchain.toml`,
         then remaining rustup toolchains (sorted descending), then `mise` rust installs and standard
         Homebrew/system paths — all verified via `--version` exit 0.
    """
    root_dir = Path(root) if root is not None else Path(__file__).resolve().parents[1]
    eff_env = os.environ if env is None else env
    home_dir = Path(home) if home is not None else Path.home()

    override = (eff_env.get("PKL_CARGO_BIN") or "").strip()
    if override:
        has_sep = os.sep in override or (os.altsep is not None and os.altsep in override)
        if has_sep:
            cand = os.path.abspath(os.path.expanduser(override))
        else:
            cand = shutil.which(override, path=eff_env.get("PATH"))
            if not cand:
                return None
        return cand if _is_working_cargo_binary(cand, env=eff_env, cwd=root_dir) else None

    which_cargo = shutil.which("cargo") if env is None else shutil.which("cargo", path=eff_env.get("PATH"))
    if which_cargo and _is_working_cargo_binary(which_cargo, env=eff_env, cwd=root_dir):
        return which_cargo

    fallback_candidates = []
    exe_names = ("cargo.exe", "cargo") if os.name == "nt" else ("cargo",)

    cargo_homes = []
    if eff_env.get("CARGO_HOME"):
        cargo_homes.append(Path(eff_env["CARGO_HOME"]).expanduser())
    cargo_homes.append(home_dir / ".cargo")
    seen_cargo_homes = set()
    for chome in cargo_homes:
        key = str(chome)
        if key in seen_cargo_homes:
            continue
        seen_cargo_homes.add(key)
        for exe in exe_names:
            fallback_candidates.append(str(chome / "bin" / exe))

    rustup_roots = []
    if eff_env.get("RUSTUP_HOME"):
        rustup_roots.append(Path(eff_env["RUSTUP_HOME"]).expanduser())
    rustup_roots.append(home_dir / ".rustup")
    dedup_rustup_roots = []
    seen_rustup = set()
    for rdir in rustup_roots:
        key = str(rdir)
        if key not in seen_rustup:
            seen_rustup.add(key)
            dedup_rustup_roots.append(rdir)

    pinned_channel = _read_pinned_rust_channel(root_dir)
    if pinned_channel:
        for rdir in dedup_rustup_roots:
            fallback_candidates.extend(_scan_rustup_toolchains(rdir, channel_prefix=pinned_channel))

    for rdir in dedup_rustup_roots:
        fallback_candidates.extend(_scan_rustup_toolchains(rdir, channel_prefix=None))

    mise_roots = []
    if eff_env.get("MISE_DATA_DIR"):
        mise_roots.append(Path(eff_env["MISE_DATA_DIR"]).expanduser())
    if eff_env.get("XDG_DATA_HOME"):
        mise_roots.append(Path(eff_env["XDG_DATA_HOME"]).expanduser() / "mise")
    mise_roots.append(home_dir / ".local/share/mise")
    seen_mise = set()
    for mdir in mise_roots:
        key = str(mdir)
        if key in seen_mise:
            continue
        seen_mise.add(key)
        rust_dir = mdir / "installs/rust"
        try:
            children = list(rust_dir.iterdir())
        except OSError:
            children = []
        mise_entries = []
        for child in children:
            try:
                if not child.is_dir():
                    continue
            except OSError:
                continue
            for exe in exe_names:
                cand = child / "bin" / exe
                try:
                    if cand.is_file():
                        mise_entries.append((_cargo_toolchain_sort_key(child.name), str(cand)))
                        break
                except OSError:
                    continue
        mise_entries.sort(key=lambda item: item[0], reverse=True)
        fallback_candidates.extend(path for _, path in mise_entries)

    std_list = _DEFAULT_STANDARD_CARGO_CANDIDATES if standard_candidates is None else standard_candidates
    fallback_candidates.extend(str(p) for p in std_list)

    tried = set()
    if which_cargo:
        tried.add(which_cargo)
        try:
            tried.add(os.path.realpath(which_cargo))
        except OSError:
            pass

    for cand in fallback_candidates:
        if cand in tried:
            continue
        tried.add(cand)
        try:
            real = os.path.realpath(cand)
        except OSError:
            real = cand
        if real in tried and real != cand:
            continue
        tried.add(real)
        if _is_working_cargo_binary(cand, env=eff_env, cwd=root_dir):
            return cand

    return None


def cargo_subprocess_env(cargo_bin, base_env=None):
    """Return a copy of `base_env` with `Path(cargo_bin).parent` prepended to `PATH`,
    plus `<prefix>/lib` prepended to `DYLD_FALLBACK_LIBRARY_PATH` (macOS) / `LD_LIBRARY_PATH` (Linux)
    when present so raw toolchain `rust-lld` resolves `@rpath/libLLVM.dylib` cleanly.
    """
    env = _prepend_bin_to_path(cargo_bin, base_env=base_env)
    if not cargo_bin:
        return env
    cargo_path = Path(cargo_bin)
    if not cargo_path.is_absolute():
        return env
    lib_var = None
    if sys.platform == "darwin":
        lib_var = "DYLD_FALLBACK_LIBRARY_PATH"
    elif sys.platform.startswith("linux"):
        lib_var = "LD_LIBRARY_PATH"
    if lib_var is None:
        return env
    lib_dir = cargo_path.parent.parent / "lib"
    try:
        has_lib = lib_dir.is_dir()
    except OSError:
        has_lib = False
    if has_lib:
        lib_str = str(lib_dir)
        existing = env.get(lib_var, "")
        parts = existing.split(os.pathsep) if existing else []
        if not parts or parts[0] != lib_str:
            env[lib_var] = f"{lib_str}{os.pathsep}{existing}" if existing else lib_str
    return env


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("fetch", "verify", "smoke"))
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--profile", choices=("reference", "performance", "native-image"), default="reference")
    args = parser.parse_args()
    try:
        if args.profile == "native-image":
            metadata = ensure_native_image_oracle(args.root, fetch=args.action == "fetch")
            filename = "native-image-provenance.json"
            label = "native-image"
        else:
            metadata = ensure_oracle(args.root, fetch=args.action == "fetch", profile=args.profile)
            filename = "provenance.json" if args.profile == "reference" else "performance-provenance.json"
            label = "JVM"
        destination = args.root.resolve() / "target/m0/oracle"
        destination.mkdir(parents=True, exist_ok=True)
        (destination / filename).write_text(json.dumps(metadata, indent=2) + "\n", encoding="utf-8")
        if args.action == "smoke":
            smoke(args.root.resolve(), metadata)
        print(f"Pkl {metadata['version']} {label} oracle verified; provenance: {destination}")
        return 0
    except (OracleError, OSError, ValueError, KeyError) as error:
        print(f"oracle: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
