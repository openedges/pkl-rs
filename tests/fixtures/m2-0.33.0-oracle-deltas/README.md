# Apple Pkl 0.33.0 Live Java Oracle Deltas

Raw UTF-8, UTF-16BE code-unit, StackFrameTransformer, and ordered Logger observations
captured directly from pinned Apple Pkl `0.33.0` (`pkl-tools-0.33.0.jar`) for frozen M2
`0.32.0` oracle inputs whose upstream Apple Pkl `0.33.0` behavior legitimately changed
(e.g. `pkl:ref` `AbstractDomain` / 2-arg `Reference` `#1957`, `Class<T>` `#1698`,
`Uri = String(isValidUrl)`, qualified class display `#1844`, `DataSize`/`Duration` hash/float
`#1790`/`#1836`, `EmptyObjectLiteralNode` frames `#1867`, `test.catch` deep force `#1839`,
`const` enforcement `#1911`, typealias frames `#1914`, `module` self-type `#1936`, YAML `#1775`).

All original frozen `0.32.0` fixture directories under `tests/fixtures/m2-*` remain byte-for-byte
untouched on disk. See `provenance.json` for the exact oracle jar SHA-256 and captured row inventory.
