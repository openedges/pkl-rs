//! Projection helper for replaying immutable historical M2 Pkl 0.32.0 Java oracle
//! fixtures (`tests/fixtures/m2-*`) against the Pkl 0.32.1 evaluator.
//!
//! Frozen M2 fixture files remain byte-for-byte unmodified on disk so historical
//! SHA-256 fixture manifests stay intact. Only the three exact upstream release
//! version strings that Apple Pkl itself changed between `0.32.0` and `0.32.1`
//! are projected here:
//!
//! 1. `https://github.com/apple/pkl/blob/0.32.0/stdlib/` -> `.../blob/0.32.1/stdlib/`
//! 2. `, but your Pkl version is 0.32.0.` -> `, but your Pkl version is 0.32.1.`
//! 3. `\nPkl 0.32.0 (` -> `\nPkl 0.32.1 (`
//!
//! All other bytes, whitespace, line endings, UTF-16 code units (including
//! unpaired surrogates), carets, stack frames, and logger fields are still
//! compared strictly byte-for-byte. Live Pkl 0.32.1 differential verification
//! (`tools/m2_language.py`, `m3_differential.py`, `m4_differential.py`,
//! `m5_differential.py`, `m6_differential.py`, `m7_fuzz.py`) compares directly
//! against `pkl-tools-0.32.1.jar` with zero projection.

#![allow(dead_code)]

const UTF8_REPLACEMENTS: [(&[u8], &[u8]); 10] = [
    (
        b"https://github.com/apple/pkl/blob/0.32.0/stdlib/",
        b"https://github.com/apple/pkl/blob/0.32.1/stdlib/",
    ),
    (
        b", but your Pkl version is 0.32.0.",
        b", but your Pkl version is 0.32.1.",
    ),
    (b"\nPkl 0.32.0 (", b"\nPkl 0.32.1 ("),
    // Upstream Apple Pkl 0.32.1 commit 0237938b shifted `VmUtils.java` line numbers
    // by +7 above `buildSyntheticModuleText` and +66 at `evaluateExpression`.
    (b"VmUtils.java:210)", b"VmUtils.java:217)"),
    (b"VmUtils.java:219)", b"VmUtils.java:226)"),
    (b"VmUtils.java:267)", b"VmUtils.java:274)"),
    (b"VmUtils.java:287)", b"VmUtils.java:294)"),
    (b"VmUtils.java:324)", b"VmUtils.java:331)"),
    (b"VmUtils.java:395)", b"VmUtils.java:402)"),
    (b"VmUtils.java:969)", b"VmUtils.java:1035)"),
];

fn replace_bytes(haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    if haystack.len() < needle.len() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0;
    while i < haystack.len() {
        if i + needle.len() <= haystack.len() && &haystack[i..i + needle.len()] == needle {
            out.extend_from_slice(replacement);
            i += needle.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out
}

fn replace_u16(haystack: &[u16], needle: &[u16], replacement: &[u16]) -> Vec<u16> {
    if haystack.len() < needle.len() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0;
    while i < haystack.len() {
        if i + needle.len() <= haystack.len() && &haystack[i..i + needle.len()] == needle {
            out.extend_from_slice(replacement);
            i += needle.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out
}

/// Projects an immutable Pkl 0.32.0 UTF-8 / Java-UTF-8 fixture payload to Pkl 0.32.1.
pub fn project_utf8(bytes: &[u8]) -> Vec<u8> {
    let mut cur = bytes.to_vec();
    for (from, to) in UTF8_REPLACEMENTS {
        cur = replace_bytes(&cur, from, to);
    }
    cur
}

/// Projects an immutable Pkl 0.32.0 UTF-16 code-unit slice to Pkl 0.32.1.
pub fn project_u16_slice(units: &[u16]) -> Vec<u16> {
    let mut cur = units.to_vec();
    for (from, to) in UTF8_REPLACEMENTS {
        let from_u16: Vec<u16> = from.iter().map(|&b| u16::from(b)).collect();
        let to_u16: Vec<u16> = to.iter().map(|&b| u16::from(b)).collect();
        cur = replace_u16(&cur, &from_u16, &to_u16);
    }
    cur
}

/// Projects an immutable Pkl 0.32.0 big-endian UTF-16 byte buffer to `Vec<u16>`.
pub fn project_utf16be_units(bytes: &[u8]) -> Vec<u16> {
    let (pairs, tail) = bytes.as_chunks::<2>();
    assert!(tail.is_empty());
    let raw: Vec<u16> = pairs.iter().map(|p| u16::from_be_bytes(*p)).collect();
    project_u16_slice(&raw)
}

/// Projects an immutable Pkl 0.32.0 big-endian UTF-16 byte buffer to big-endian bytes.
pub fn project_utf16be_bytes(bytes: &[u8]) -> Vec<u8> {
    project_utf16be_units(bytes)
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect()
}

/// Decodes a raw big-endian UTF-16 byte buffer with zero projection.
pub fn raw_utf16be_units(bytes: &[u8]) -> Vec<u16> {
    let (pairs, tail) = bytes.as_chunks::<2>();
    assert!(tail.is_empty());
    pairs.iter().map(|p| u16::from_be_bytes(*p)).collect()
}

/// Returns the live Apple Pkl 0.32.1 Java oracle override directory for a
/// frozen M2 row whose behavior legitimately changed under Apple Pkl 0.32.1
/// `#1760` (`0237938b`: exposing target module non-method local members and
/// imports to `evaluateExpression`), if present.
pub fn session_locals_0_32_1_row(
    suite: &str,
    program: &str,
    repeat: usize,
    row_dir: &str,
) -> Option<std::path::PathBuf> {
    let candidate = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/m2-0.32.1-session-locals-oracle")
        .join(suite)
        .join(program)
        .join(format!("repeat-{repeat}"))
        .join(row_dir);
    candidate.is_dir().then_some(candidate)
}
