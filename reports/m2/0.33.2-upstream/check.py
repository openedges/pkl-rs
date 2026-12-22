"""Compare isolated proposed changes. These captures cannot qualify the pinned release."""
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path.cwd() / "tools"))
import benchmark
import m2_class_lifecycle as lifecycle
import oracle

root = lifecycle.ROOT
proposals = Path(__file__).resolve().parent
binary, out = (Path(arg).resolve() for arg in sys.argv[1:])
out.mkdir()
meta = oracle.ensure_oracle(root)
benchmark.write_json(out / "base-oracle.json", meta)
env = meta["environment"]
core = Path("pkl-core/src/main/java/org/pkl/core")
sources = [core / "runtime/VmUtils.java", core / "ast/member/ClassNode.java"]
for src in sources:
    (out / src.parent).mkdir(parents=True, exist_ok=True)
    shutil.copyfile(root / "external/pkl" / src, out / src)
patch = proposals / "pkl-0.33.2.patch"
subprocess.run(["patch", "-p1", "-i", str(patch)], cwd=out, check=True, stdin=subprocess.DEVNULL)
# The published tools jar relocates Paguro. Only the build copies need its shaded import.
for src in sources:
    path = out / src
    path.write_text(path.read_text().replace("org.organicdesign.fp.collections.ImMap",
                                             "org.pkl.thirdparty.paguro.collections.ImMap"))
classes = out / "classes"
classes.mkdir()
lifecycle.checked(benchmark.capture([
    str(Path(meta["java"]).with_name("javac")), "-proc:none", "-cp", meta["artifact"],
    "-d", str(classes), *(str(out / src) for src in sources),
    str(root / "tools/java/M2ClassLifecycleProbe.java")], root, env, out / "javac"))
commands = {"java": lifecycle.java_command(meta, classes, lifecycle.REPORT_SCHEMA),
            "rust": lifecycle.candidate_command(binary, meta)}
files = [binary, patch, proposals / "pkl-rs.patch", *classes.rglob("*.class")]
benchmark.write_json(out / "sha256.json", {str(p): oracle.sha256(p) for p in files})

keywords = root / "tests/fixtures/m2"
value = b"List(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11)"
cases = {word: ((keywords / f"token-stage97-{word}-identifier-classes.pkl").read_bytes(),
                ["result", "result"], [value, value]) for word in ("true", "false", "null")}
cycle = (root / lifecycle.FIXTURES / "super-mutual.pkl").read_bytes()
calls = ["isA", "isB", "isA", "construct", "isA"]
# None denotes an ordinary PklException with a byte-identical diagnostic.
expected = [None, b"true", b"true", None, b"true"]
cases.update({
    "quoted": (b"local `a-b` = 11\nresult = `a-b`\n", ["result"], [b"11"]),
    "mutual": (cycle, calls, expected),
    "indirect": (cycle.replace(b"B extends A", b"B extends C {}\nopen class C extends A"), calls, expected),
    "self": (b"open class A extends A {}\nisA = A == A\n", ["isA", "isA"], [None, b"true"]),
    "valid": (cycle.replace(b"B extends A", b"B"), calls, [b"true", *expected[1:]]),
    "closed": (b"class A extends B {}\nclass B {}\nisA = A == A\n", ["isA"], [None]),
})
fixtures = root / lifecycle.FIXTURES
for spec in lifecycle.manifest_at(root)["sequences"]:
    cases["inventory-" + spec["id"]] = ((fixtures / spec["source"]).read_bytes(),
                                       (fixtures / spec["expressions"]).read_text().splitlines(), None)

failed = []
for name, (source, expressions, values) in cases.items():
    folder = out / name
    folder.mkdir()
    (folder / "input.pkl").write_bytes(source)
    (folder / "queries").write_text("".join(x + "\n" for x in expressions))
    for repeat in range(lifecycle.REPETITIONS):
        run = folder / str(repeat)
        rows = {lang: benchmark.capture([*cmd, str(folder / "input.pkl"), str(folder / "queries"),
                                         str(run / lang)], root, env, run / lang, timeout=30)
                for lang, cmd in commands.items()}
        observed = lifecycle.observe_pair(run, rows, expressions, list(commands))
        benchmark.write_json(run / "observed.json", observed)
        for row in observed["comparisons"]:
            i = row["index"]
            ok = row["status"] == "pass"
            if ok and values is not None:
                wanted = values[i]
                status = (run / "java" / f"{i}.status.bin").read_bytes()
                ok = (status == b"error\n" if wanted is None else
                      status == b"success\n" and (run / "java" / f"{i}.stdout.bin").read_bytes() == wanted)
            if not ok:
                failed.append((name, repeat, i))
        print(name, repeat, [row["status"] for row in observed["comparisons"]])
if failed:
    sys.exit(f"Failed comparisons or unexpected results: {failed}")
