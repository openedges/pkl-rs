//! Projection helper for replaying immutable historical M2 Pkl 0.32.0 Java oracle
//! fixtures (`tests/fixtures/m2-*`) against the Pkl 0.33.2 evaluator.
//!
//! Frozen M2 fixture files remain byte-for-byte unmodified on disk so historical
//! SHA-256 fixture manifests stay intact. Only exact upstream changes between
//! Apple Pkl `0.32.0` and `0.33.2` are projected here:
//!
//! 1. Release version strings (`blob/0.32.0/stdlib/` -> `blob/0.33.2/stdlib/`,
//!    `, but your Pkl version is 0.32.0.`, `\nPkl 0.32.0 (`).
//! 2. Upstream `stdlib/*.pkl` declaration line shifts derived from
//!    `git -C external/pkl diff 0.32.0..0.33.2 -- stdlib/` (for both
//!    `https://github.com/apple/pkl/blob/0.33.2/stdlib/<mod>.pkl#L<n>` and
//!    `(pkl:<mod>)` stack frames, adjusting caret alignment when line-number
//!    digit widths change).
//! 3. Upstream singular/plural diagnostic grammar fixes in Apple Pkl 0.33.0
//!    (`Expected 1 function arguments` -> `Expected 1 function argument`,
//!    `Expected N type argument(s)` -> `Expected 1 type argument` / `N type arguments`).
//! 4. Upstream `VmUtils.java` line-number shifts.
//!
//! All other bytes, whitespace, line endings, UTF-16 code units (including
//! unpaired surrogates), carets, stack frames, and logger fields are still
//! compared strictly byte-for-byte. Live Pkl 0.33.2 differential verification
//! (`tools/m2_language.py`, `m3_differential.py`, `m4_differential.py`,
//! `m5_differential.py`, `m6_differential.py`, `m7_fuzz.py`) compares directly
//! against `pkl-tools-0.33.2.jar` with zero projection.

#![allow(dead_code)]

const VERSION_0_33_0_TO_0_33_2: [(&[u8], &[u8]); 3] = [
    (
        b"https://github.com/apple/pkl/blob/0.33.0/stdlib/",
        b"https://github.com/apple/pkl/blob/0.33.2/stdlib/",
    ),
    (
        b", but your Pkl version is 0.33.0.",
        b", but your Pkl version is 0.33.2.",
    ),
    (b"\nPkl 0.33.0 (", b"\nPkl 0.33.2 ("),
];

const UTF8_REPLACEMENTS: [(&[u8], &[u8]); 20] = [
    (
        b"https://github.com/apple/pkl/blob/0.32.0/stdlib/",
        b"https://github.com/apple/pkl/blob/0.33.2/stdlib/",
    ),
    (
        b"https://github.com/apple/pkl/blob/0.32.1/stdlib/",
        b"https://github.com/apple/pkl/blob/0.33.2/stdlib/",
    ),
    (
        b"https://github.com/apple/pkl/blob/0.33.0/stdlib/",
        b"https://github.com/apple/pkl/blob/0.33.2/stdlib/",
    ),
    (
        b", but your Pkl version is 0.32.0.",
        b", but your Pkl version is 0.33.2.",
    ),
    (
        b", but your Pkl version is 0.32.1.",
        b", but your Pkl version is 0.33.2.",
    ),
    (
        b", but your Pkl version is 0.33.0.",
        b", but your Pkl version is 0.33.2.",
    ),
    (b"\nPkl 0.32.0 (", b"\nPkl 0.33.2 ("),
    (b"\nPkl 0.32.1 (", b"\nPkl 0.33.2 ("),
    (b"\nPkl 0.33.0 (", b"\nPkl 0.33.2 ("),
    // Apple Pkl 0.33.0 singular/plural message grammar fixes (#1898 / ChoiceFormat).
    (
        b"Expected 1 function arguments ",
        b"Expected 1 function argument ",
    ),
    (
        b"Expected 1 type argument(s) ",
        b"Expected 1 type argument ",
    ),
    (
        b"Expected 0 type argument(s) ",
        b"Expected 0 type arguments ",
    ),
    (b" type argument(s) ", b" type arguments "),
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

type LineShift = fn(&str, usize) -> usize;

/// Declaration positions from `git -C external/pkl diff 0.33.0..0.33.2 -- stdlib/`.
fn shift_0_33_0(file: &str, line: usize) -> usize {
    match file {
        "base.pkl" if line > 1622 => line + 9,
        "semver.pkl" if line > 59 => line + 6,
        "shell.pkl" if line > 35 => line + 3,
        _ => line,
    }
}

/// Exact 0.32.0 -> 0.33.2 stdlib line-shift tables derived from
/// `git -C external/pkl diff 0.32.0..0.33.2 -- stdlib/`.
fn shift_stdlib_line(file: &str, old_line: usize) -> usize {
    let ranges: &[(usize, usize, isize)] = match file {
        "Command.pkl" => &[(39, 41, 1), (45, 300, 3)],
        "EvaluatorSettings.pkl" => &[(303, 438, 25)],
        "base.pkl" => &[
            (26, 26, 1),
            (27, 1341, 2),
            (1342, 1604, 18),
            (1605, 1643, 27),
            (1644, 1649, 33),
            (1650, 3756, 39),
        ],
        "protobuf.pkl" => &[(20, 21, 5), (22, 60, 6)],
        "ref.pkl" => &[(31, 33, -2), (39, 41, -6), (47, 47, -10), (51, 234, -11)],
        "reflect.pkl" => &[(33, 109, 1), (110, 433, 4), (434, 451, 9)],
        "semver.pkl" => &[(60, usize::MAX, 6)],
        "shell.pkl" => &[(36, usize::MAX, 3)],
        "settings.pkl" => &[(20, 20, 1), (23, 86, 9)],
        "test.pkl" => &[(91, 95, 2), (96, 97, 4)],
        _ => return old_line,
    };
    for &(start, end, delta) in ranges {
        if old_line >= start && old_line <= end {
            return (old_line as isize + delta) as usize;
        }
    }
    old_line
}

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

type StdlibFrameFooter<'a> = (&'a str, Option<(usize, usize, usize)>);

/// Parses an ASCII stdlib frame footer line (either `(.../blob/0.33.2/stdlib/<file>#L<n>)`
/// or `(pkl:<mod>)`), returning `(stdlib_file, optional_url_line, optional_line_digits_range)`.
fn parse_stdlib_frame_footer(ascii: &str) -> Option<StdlibFrameFooter<'_>> {
    if !ascii.starts_with("at ") {
        return None;
    }
    const URL_PREFIX: &str = "https://github.com/apple/pkl/blob/0.33.2/stdlib/";
    if let Some(pos) = ascii.find(URL_PREFIX) {
        let rest_start = pos + URL_PREFIX.len();
        let rest = &ascii[rest_start..];
        let hash = rest.find("#L")?;
        let file = &rest[..hash];
        let digits_start = rest_start + hash + 2;
        let digits_rest = &ascii[digits_start..];
        let digits_end_rel = digits_rest
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits_end_rel == 0 {
            return None;
        }
        let old_line: usize = digits_rest[..digits_end_rel].parse().ok()?;
        return Some((
            file,
            Some((old_line, digits_start, digits_start + digits_end_rel)),
        ));
    }
    if let Some(open) = ascii.rfind("(pkl:")
        && ascii.ends_with(')')
    {
        let module = &ascii[open + 5..ascii.len() - 1];
        let file = match module {
            "base" => "base.pkl",
            "reflect" => "reflect.pkl",
            "ref" => "ref.pkl",
            "protobuf" => "protobuf.pkl",
            "test" => "test.pkl",
            "semver" => "semver.pkl",
            "shell" => "shell.pkl",
            "settings" => "settings.pkl",
            "Command" => "Command.pkl",
            "EvaluatorSettings" => "EvaluatorSettings.pkl",
            _ => return None,
        };
        return Some((file, None));
    }
    None
}

/// Shifts stdlib frame line numbers on an ASCII-compatible byte slice while leaving
/// all non-ASCII bytes (including invalid UTF-8 / Java-UTF-8) untouched.
fn shift_stdlib_frames_bytes(input: &[u8], shift: LineShift) -> Vec<u8> {
    if !input.windows(4).any(|w| w == b"pkl:" || w == b"stdl") {
        return input.to_vec();
    }
    let has_trailing_nl = input.ends_with(b"\n");
    let mut lines: Vec<Vec<u8>> = input.split(|&b| b == b'\n').map(|s| s.to_vec()).collect();
    if has_trailing_nl {
        lines.pop();
    }
    for i in 0..lines.len() {
        let Ok(footer) = std::str::from_utf8(&lines[i]) else {
            continue;
        };
        let Some((file, url_info)) = parse_stdlib_frame_footer(footer) else {
            continue;
        };
        let file = file.to_owned();
        if let Some((old_line, d_start, d_end)) = url_info {
            let new_line = shift(&file, old_line);
            if new_line != old_line {
                let mut replaced = Vec::with_capacity(lines[i].len() + 2);
                replaced.extend_from_slice(&lines[i][..d_start]);
                replaced.extend_from_slice(new_line.to_string().as_bytes());
                replaced.extend_from_slice(&lines[i][d_end..]);
                lines[i] = replaced;
                shift_preceding_source_lines_bytes(&mut lines, i, &file, Some(old_line), shift);
            }
        } else {
            shift_preceding_source_lines_bytes(&mut lines, i, &file, None, shift);
        }
    }
    let mut out = Vec::with_capacity(input.len() + 16);
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push(b'\n');
        }
        out.extend_from_slice(line);
    }
    if has_trailing_nl {
        out.push(b'\n');
    }
    out
}

fn parse_numbered_source_prefix_bytes(line: &[u8]) -> Option<(usize, usize, usize)> {
    let lead_spaces = line.iter().take_while(|&&b| b == b' ').count();
    let digits_end = lead_spaces
        + line[lead_spaces..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
    if digits_end == lead_spaces {
        return None;
    }
    if line.get(digits_end..digits_end + 3) != Some(b" | ") {
        return None;
    }
    let n: usize = std::str::from_utf8(&line[lead_spaces..digits_end])
        .ok()?
        .parse()
        .ok()?;
    Some((lead_spaces, digits_end, n))
}

fn shift_preceding_source_lines_bytes(
    lines: &mut [Vec<u8>],
    footer_idx: usize,
    file: &str,
    expected_old: Option<usize>,
    shift: LineShift,
) {
    // Walk backwards across the caret line(s) and numbered source line(s) for this frame.
    let mut idx = footer_idx;
    let mut width_delta: isize = 0;
    let mut caret_indices: Vec<usize> = Vec::new();
    while idx > 0 {
        idx -= 1;
        if lines[idx].is_empty() {
            break;
        }
        if let Some((lead, d_end, old_n)) = parse_numbered_source_prefix_bytes(&lines[idx]) {
            if let Some(exp) = expected_old
                && old_n != exp
            {
                // Multi-line snippet: still shift every line in this frame's source block.
            }
            let new_n = shift(file, old_n);
            if new_n != old_n {
                let old_w = lead + (d_end - lead);
                let new_digits = new_n.to_string();
                let new_w = lead + new_digits.len();
                width_delta = new_w as isize - old_w as isize;
                let mut replaced = Vec::with_capacity(lines[idx].len() + 2);
                replaced.extend_from_slice(&lines[idx][..lead]);
                replaced.extend_from_slice(new_digits.as_bytes());
                replaced.extend_from_slice(&lines[idx][d_end..]);
                lines[idx] = replaced;
            }
            // Adjust any caret lines immediately below this source line if digit width changed.
            if width_delta != 0 {
                for &ci in &caret_indices {
                    if width_delta > 0 {
                        let mut padded = vec![b' '; width_delta as usize];
                        padded.extend_from_slice(&lines[ci]);
                        lines[ci] = padded;
                    } else {
                        let drop_n = (-width_delta) as usize;
                        let spaces = lines[ci].iter().take_while(|&&b| b == b' ').count();
                        let trim = drop_n.min(spaces);
                        lines[ci].drain(..trim);
                    }
                }
            }
            caret_indices.clear();
            width_delta = 0;
        } else if lines[idx].iter().all(|&b| b == b' ' || b == b'^') && lines[idx].contains(&b'^') {
            caret_indices.push(idx);
        } else {
            break;
        }
    }
}

fn u16_ascii_string(slice: &[u16]) -> Option<String> {
    let mut s = String::with_capacity(slice.len());
    for &u in slice {
        if u > 0x7F {
            return None;
        }
        s.push(u as u8 as char);
    }
    Some(s)
}

fn parse_numbered_source_prefix_u16(line: &[u16]) -> Option<(usize, usize, usize)> {
    let lead_spaces = line.iter().take_while(|&&u| u == u16::from(b' ')).count();
    let digits_end = lead_spaces
        + line[lead_spaces..]
            .iter()
            .take_while(|&&u| u >= u16::from(b'0') && u <= u16::from(b'9'))
            .count();
    if digits_end == lead_spaces {
        return None;
    }
    if line.get(digits_end..digits_end + 3)
        != Some(&[u16::from(b' '), u16::from(b'|'), u16::from(b' ')])
    {
        return None;
    }
    let mut n = 0usize;
    for &u in &line[lead_spaces..digits_end] {
        n = n
            .checked_mul(10)?
            .checked_add((u - u16::from(b'0')) as usize)?;
    }
    Some((lead_spaces, digits_end, n))
}

fn shift_stdlib_frames_u16(input: &[u16], shift: LineShift) -> Vec<u16> {
    let has_trailing_nl = input.last() == Some(&u16::from(b'\n'));
    let mut lines: Vec<Vec<u16>> = input
        .split(|&u| u == u16::from(b'\n'))
        .map(|s| s.to_vec())
        .collect();
    if has_trailing_nl {
        lines.pop();
    }
    for i in 0..lines.len() {
        let Some(footer) = u16_ascii_string(&lines[i]) else {
            continue;
        };
        let Some((file, url_info)) = parse_stdlib_frame_footer(&footer) else {
            continue;
        };
        let file = file.to_owned();
        if let Some((old_line, d_start, d_end)) = url_info {
            let new_line = shift(&file, old_line);
            if new_line != old_line {
                let new_digits: Vec<u16> = new_line.to_string().bytes().map(u16::from).collect();
                let mut replaced = Vec::with_capacity(lines[i].len() + 2);
                replaced.extend_from_slice(&lines[i][..d_start]);
                replaced.extend_from_slice(&new_digits);
                replaced.extend_from_slice(&lines[i][d_end..]);
                lines[i] = replaced;
                shift_preceding_source_lines_u16(&mut lines, i, &file, shift);
            }
        } else {
            shift_preceding_source_lines_u16(&mut lines, i, &file, shift);
        }
    }
    let mut out = Vec::with_capacity(input.len() + 16);
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push(u16::from(b'\n'));
        }
        out.extend_from_slice(line);
    }
    if has_trailing_nl {
        out.push(u16::from(b'\n'));
    }
    out
}

fn shift_preceding_source_lines_u16(
    lines: &mut [Vec<u16>],
    footer_idx: usize,
    file: &str,
    shift: LineShift,
) {
    let mut idx = footer_idx;
    let mut caret_indices: Vec<usize> = Vec::new();
    while idx > 0 {
        idx -= 1;
        if lines[idx].is_empty() {
            break;
        }
        if let Some((lead, d_end, old_n)) = parse_numbered_source_prefix_u16(&lines[idx]) {
            let new_n = shift(file, old_n);
            let mut width_delta = 0isize;
            if new_n != old_n {
                let old_w = lead + (d_end - lead);
                let new_digits: Vec<u16> = new_n.to_string().bytes().map(u16::from).collect();
                let new_w = lead + new_digits.len();
                width_delta = new_w as isize - old_w as isize;
                let mut replaced = Vec::with_capacity(lines[idx].len() + 2);
                replaced.extend_from_slice(&lines[idx][..lead]);
                replaced.extend_from_slice(&new_digits);
                replaced.extend_from_slice(&lines[idx][d_end..]);
                lines[idx] = replaced;
            }
            if width_delta != 0 {
                for &ci in &caret_indices {
                    if width_delta > 0 {
                        let mut padded = vec![u16::from(b' '); width_delta as usize];
                        padded.extend_from_slice(&lines[ci]);
                        lines[ci] = padded;
                    } else {
                        let drop_n = (-width_delta) as usize;
                        let spaces = lines[ci]
                            .iter()
                            .take_while(|&&u| u == u16::from(b' '))
                            .count();
                        let trim = drop_n.min(spaces);
                        lines[ci].drain(..trim);
                    }
                }
            }
            caret_indices.clear();
        } else if lines[idx]
            .iter()
            .all(|&u| u == u16::from(b' ') || u == u16::from(b'^'))
            && lines[idx].contains(&u16::from(b'^'))
        {
            caret_indices.push(idx);
        } else {
            break;
        }
    }
}

/// Projects an immutable Pkl 0.32.0 UTF-8 / Java-UTF-8 fixture payload to Pkl 0.33.2.
pub fn project_utf8(bytes: &[u8]) -> Vec<u8> {
    let mut cur = bytes.to_vec();
    for (from, to) in UTF8_REPLACEMENTS {
        cur = replace_bytes(&cur, from, to);
    }
    shift_stdlib_frames_bytes(&cur, shift_stdlib_line)
}

/// Projects an immutable Pkl 0.32.0 UTF-16 code-unit slice to Pkl 0.33.2.
pub fn project_u16_slice(units: &[u16]) -> Vec<u16> {
    let mut cur = units.to_vec();
    for (from, to) in UTF8_REPLACEMENTS {
        let from_u16: Vec<u16> = from.iter().map(|&b| u16::from(b)).collect();
        let to_u16: Vec<u16> = to.iter().map(|&b| u16::from(b)).collect();
        cur = replace_u16(&cur, &from_u16, &to_u16);
    }
    shift_stdlib_frames_u16(&cur, shift_stdlib_line)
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

/// Projects an immutable Pkl 0.33.0 delta UTF-8 payload to the current version.
pub fn project_0_33_0_utf8(bytes: &[u8]) -> Vec<u8> {
    let mut cur = bytes.to_vec();
    for (from, to) in VERSION_0_33_0_TO_0_33_2 {
        cur = replace_bytes(&cur, from, to);
    }
    shift_stdlib_frames_bytes(&cur, shift_0_33_0)
}

/// Projects an immutable Pkl 0.33.0 delta big-endian UTF-16 byte buffer to `Vec<u16>`.
pub fn project_0_33_0_utf16be_units(bytes: &[u8]) -> Vec<u16> {
    let mut cur = raw_utf16be_units(bytes);
    for (from, to) in VERSION_0_33_0_TO_0_33_2 {
        let from_u16: Vec<u16> = from.iter().map(|&b| u16::from(b)).collect();
        let to_u16: Vec<u16> = to.iter().map(|&b| u16::from(b)).collect();
        cur = replace_u16(&cur, &from_u16, &to_u16);
    }
    shift_stdlib_frames_u16(&cur, shift_0_33_0)
}

/// Projects an immutable Pkl 0.33.0 delta big-endian UTF-16 byte buffer to big-endian bytes.
pub fn project_0_33_0_utf16be_bytes(bytes: &[u8]) -> Vec<u8> {
    project_0_33_0_utf16be_units(bytes)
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

/// Projects an immutable Pkl 0.32.x UTF-8 string to Pkl 0.33.2.
pub fn project_str(text: &str) -> String {
    String::from_utf8(project_utf8(text.as_bytes())).expect("UTF-8 projection")
}

/// Projects an immutable Pkl 0.32.x string to Pkl 0.33.0 UTF-16 code units.
pub fn project_str_u16(text: &str) -> Vec<u16> {
    let raw: Vec<u16> = text.encode_utf16().collect();
    project_u16_slice(&raw)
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

pub fn oracle_0_33_2_path(rel_path: &str) -> Option<std::path::PathBuf> {
    let candidate = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(DELTAS)
        .join(rel_path);
    candidate.exists().then_some(candidate)
}

/// Returns the live Apple Pkl 0.33.0 oracle override directory/file under
/// `tests/fixtures/m2-0.33.0-oracle-deltas/<rel_path>` for a frozen M2 fixture
/// row whose upstream Apple Pkl 0.33.0 output legitimately changed.
pub fn oracle_0_33_0_path(rel_path: &str) -> Option<std::path::PathBuf> {
    let candidate = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/m2-0.33.0-oracle-deltas")
        .join(rel_path);
    candidate.exists().then_some(candidate)
}

const DELTAS: &str = "m2-0.33.2-oracle-deltas";

pub fn is_live_0_33_2_path(path: &std::path::Path) -> bool {
    path.components().any(|c| c.as_os_str() == DELTAS)
}

pub fn mode_dir(input: &std::path::Path, mode: &str) -> std::path::PathBuf {
    let suite = input.parent().unwrap();
    let current = suite
        .parent()
        .unwrap()
        .join(DELTAS)
        .join(suite.file_name().unwrap())
        .join(input.file_name().unwrap())
        .join(mode);
    if current.is_dir() {
        current
    } else {
        input.join(mode)
    }
}

/// Returns the most recent available Apple Pkl override for a structured
/// suite/program/repeat/row_dir fixture row, if present.
pub fn oracle_0_33_0_row(
    suite: &str,
    program: &str,
    repeat: usize,
    row_dir: &str,
) -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    for version in [DELTAS, "m2-0.33.0-oracle-deltas"] {
        let base = root.join(version).join(suite).join(program);
        let candidate = base.join(format!("repeat-{repeat}")).join(row_dir);
        if candidate.is_dir() {
            return Some(candidate);
        }
        if repeat > 0 {
            let fallback = base.join("repeat-0").join(row_dir);
            if fallback.is_dir() {
                return Some(fallback);
            }
        }
    }
    None
}

/// Resolved expected oracle directory carrying whether its bytes are already
/// live Pkl 0.33.0 captures (compared raw with zero projection) or historical
/// Pkl 0.32.x captures (projected through `project_utf8` / `project_utf16be_*`).
pub struct ExpectedDir {
    pub dir: std::path::PathBuf,
    pub is_live_0_33_0: bool,
}

impl ExpectedDir {
    pub fn resolve_row(
        suite: &str,
        program: &str,
        repeat: usize,
        row_dir: &str,
        fallback: std::path::PathBuf,
    ) -> Self {
        if let Some(dir) = oracle_0_33_0_row(suite, program, repeat, row_dir) {
            return Self {
                dir,
                is_live_0_33_0: true,
            };
        }
        if let Some(dir) = session_locals_0_32_1_row(suite, program, repeat, row_dir) {
            return Self {
                dir,
                is_live_0_33_0: false,
            };
        }
        Self {
            dir: fallback,
            is_live_0_33_0: false,
        }
    }

    pub fn resolve_path(rel_path: &str, fallback: std::path::PathBuf) -> Self {
        if let Some(dir) = oracle_0_33_0_path(rel_path) {
            return Self {
                dir,
                is_live_0_33_0: true,
            };
        }
        Self {
            dir: fallback,
            is_live_0_33_0: false,
        }
    }

    pub fn raw(&self, file: &str) -> Vec<u8> {
        let path = self.dir.join(file);
        std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    pub fn utf8_field(&self, stem: &str) -> Vec<u8> {
        read_utf8_at(&self.dir, stem)
    }

    pub fn utf16be_units_field(&self, stem: &str) -> Vec<u16> {
        read_utf16be_units_at(&self.dir, stem)
    }

    pub fn utf16be_bytes_field(&self, stem: &str) -> Vec<u8> {
        read_utf16be_bytes_at(&self.dir, stem)
    }

    pub fn matches_field(&self, stem: &str, actual: &[u16]) -> bool {
        self.utf16be_units_field(stem) == actual
            && self.utf8_field(stem)
                == pkl_runtime::value::PklString::from_utf16(actual.to_vec())
                    .to_java_utf8()
                    .as_bytes()
    }

    /// Compares a Logger `position` field against the Java oracle, accounting for
    /// Apple Pkl >= 0.32.1 `VmUtils.buildSyntheticModuleText` prepending
    /// `` `THE REPL TEXT EXPR` =  `` (23 chars) on line 1 of `repl:text`.
    pub fn matches_log_position(&self, prefix: &str, module_uri: &[u16], actual: &[u16]) -> bool {
        let stem = format!("{prefix}.position");
        if self.matches_field(&stem, actual) {
            return true;
        }
        if self.is_live_0_33_0 {
            return false;
        }
        let repl_u16: Vec<u16> = "repl:text".encode_utf16().collect();
        if module_uri != repl_u16.as_slice() {
            return false;
        }
        let Ok(pos) = String::from_utf16(actual) else {
            return false;
        };
        let Some((start, end)) = pos.split_once('-') else {
            return false;
        };
        let Some((sl, sc)) = start.split_once(':') else {
            return false;
        };
        let Some((el, ec)) = end.split_once(':') else {
            return false;
        };
        if sl != "1" || el != "1" {
            return false;
        }
        let (Ok(sc), Ok(ec)) = (sc.parse::<usize>(), ec.parse::<usize>()) else {
            return false;
        };
        if sc > 23 && ec > 23 {
            let unshifted = format!("1:{}-1:{}", sc - 23, ec - 23);
            let unshifted_u16: Vec<u16> = unshifted.encode_utf16().collect();
            if self.matches_field(&stem, &unshifted_u16) {
                return true;
            }
        }
        false
    }
}

pub fn is_live_0_33_0_path(path: &std::path::Path) -> bool {
    path.components()
        .any(|c| c.as_os_str() == "m2-0.33.0-oracle-deltas")
}

pub fn read_utf8_at(dir: &std::path::Path, stem: &str) -> Vec<u8> {
    let bytes = std::fs::read(dir.join(format!("{stem}.bin"))).unwrap();
    if is_live_0_33_2_path(dir) {
        bytes
    } else if is_live_0_33_0_path(dir) {
        project_0_33_0_utf8(&bytes)
    } else {
        project_utf8(&bytes)
    }
}

pub fn read_utf16be_units_at(dir: &std::path::Path, stem: &str) -> Vec<u16> {
    let bytes = std::fs::read(dir.join(format!("{stem}.code-units.bin"))).unwrap();
    if is_live_0_33_2_path(dir) {
        raw_utf16be_units(&bytes)
    } else if is_live_0_33_0_path(dir) {
        project_0_33_0_utf16be_units(&bytes)
    } else {
        project_utf16be_units(&bytes)
    }
}

pub fn read_utf16be_bytes_at(dir: &std::path::Path, stem: &str) -> Vec<u8> {
    let bytes = std::fs::read(dir.join(format!("{stem}.code-units.bin"))).unwrap();
    if is_live_0_33_2_path(dir) {
        bytes
    } else if is_live_0_33_0_path(dir) {
        project_0_33_0_utf16be_bytes(&bytes)
    } else {
        project_utf16be_bytes(&bytes)
    }
}

pub fn matches_field_at(dir: &std::path::Path, stem: &str, actual: &[u16]) -> bool {
    if read_utf16be_units_at(dir, stem) == actual
        && read_utf8_at(dir, stem)
            == pkl_runtime::value::PklString::from_utf16(actual.to_vec())
                .to_java_utf8()
                .as_bytes()
    {
        return true;
    }
    // Frozen 0.32.0 repl:text Logger positions predate Apple Pkl 0.32.1+/0.33.0's
    // 23-char EXPRESSION_PREAMBLE (#1760). Live 0.33.0 deltas compare exact raw bytes.
    if !is_live_0_33_2_path(dir)
        && !is_live_0_33_0_path(dir)
        && let Some(prefix) = stem.strip_suffix(".position")
        && prefix.starts_with("log-")
        && std::fs::read(dir.join(format!("{prefix}.module-uri.bin")))
            .ok()
            .as_deref()
            == Some(b"repl:text")
    {
        let repl_u16: Vec<u16> = "repl:text".encode_utf16().collect();
        return matches_log_position_at(dir, prefix, &repl_u16, actual);
    }
    false
}

pub fn matches_log_position_at(
    dir: &std::path::Path,
    prefix: &str,
    module_uri: &[u16],
    actual: &[u16],
) -> bool {
    let ed = ExpectedDir {
        dir: dir.to_path_buf(),
        is_live_0_33_0: is_live_0_33_0_path(dir),
    };
    ed.matches_log_position(prefix, module_uri, actual)
}

/// Returns raw live Apple Pkl 0.33.0 oracle `(kind, utf16_units, utf8_bytes)` for a
/// captured expression row under `tests/fixtures/m2-0.33.0-oracle-deltas/<rel_path>`, if present.
pub fn oracle_0_33_0_outcome(rel_path: &str) -> Option<(&'static str, Vec<u16>, Vec<u8>)> {
    let dir = oracle_0_33_0_path(rel_path)?;
    let status = std::fs::read(dir.join("result.status.bin")).ok()?;
    let (kind, stem) = if status == b"success\n" {
        ("value", "result.stdout")
    } else {
        ("error", "result.stderr")
    };
    let utf8 = project_0_33_0_utf8(&std::fs::read(dir.join(format!("{stem}.bin"))).ok()?);
    let utf16 = project_0_33_0_utf16be_units(
        &std::fs::read(dir.join(format!("{stem}.code-units.bin"))).ok()?,
    );
    Some((kind, utf16, utf8))
}

/// Returns the frozen Apple Pkl 0.33.1 oracle override directory/file under
/// `tests/fixtures/m2-0.33.1-oracle-deltas/<rel_path>` for a frozen M2 fixture
/// row whose upstream Apple Pkl 0.33.1 output legitimately changed.
pub fn oracle_0_33_1_path(rel_path: &str) -> Option<std::path::PathBuf> {
    let candidate = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/m2-0.33.1-oracle-deltas")
        .join(rel_path);
    candidate.exists().then_some(candidate)
}

/// Returns raw live Apple Pkl 0.33.1/0.33.0 oracle `(exit_code, stdout, stderr)` for a
/// captured CLI-profile module under `tests/fixtures/m2-0.33.{1,0}-oracle-deltas/<rel_path>`, if present.
pub fn oracle_0_33_0_cli(rel_path: &str) -> Option<(i32, Vec<u8>, Vec<u8>)> {
    if let Some(dir) = oracle_0_33_1_path(rel_path) {
        let exit: i32 = std::fs::read_to_string(dir.join("exit.txt"))
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let stdout = std::fs::read(dir.join("stdout.bin")).ok()?;
        let stderr = std::fs::read(dir.join("stderr.bin")).ok()?;
        return Some((exit, stdout, stderr));
    }
    let dir = oracle_0_33_0_path(rel_path)?;
    let exit: i32 = std::fs::read_to_string(dir.join("exit.txt"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let stdout = project_0_33_0_utf8(&std::fs::read(dir.join("stdout.bin")).ok()?);
    let stderr = project_0_33_0_utf8(&std::fs::read(dir.join("stderr.bin")).ok()?);
    Some((exit, stdout, stderr))
}
