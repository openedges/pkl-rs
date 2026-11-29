# Apple Pkl 0.32.1 Session-Local Oracle Deltas (#1760)

Raw UTF-8, UTF-16BE code-unit, and ordered Logger observations captured directly from pinned
Apple Pkl `0.32.1` (`pkl-tools-0.32.1.jar`) for frozen M2 `0.32.0` oracle rows whose outcome
legitimately changed under Apple Pkl `0.32.1` commit `0237938b` (#1760: exposing target module
non-method local properties, classes, typealiases, and imports to `evaluateExpression` / `-x`).

Note on `repl:text` line-1 `Logger` columns: Apple Pkl `0.32.1` (`VmUtils.buildSyntheticModuleText`)
prepends `` `THE REPL TEXT EXPR` =  `` (23 characters) to the synthetic module text parsed for
`evaluateExpression`. `StackTraceRenderer` strips this 23-character preamble when rendering errors,
but `Logger` callbacks in Java `0.32.1` still receive `startColumn + 23` / `endColumn + 23` on line 1
of `repl:text`. `pkl-runtime` resolves target-module local bindings directly in the resolver without
prepending a synthetic property assignment to user expressions, so Rust `Logger` callbacks report exact
user-expression columns; the reflection oracle test verifies the exact `+23` relation against the raw
Java `0.32.1` capture (`reflection-types/063-q0063` and `reflection-types-power/017-q0017`).

The original frozen `0.32.0` fixture directories under `tests/fixtures/m2-*` remain untouched.
See `provenance.json` for the exact oracle jar SHA-256 and captured row inventory.
