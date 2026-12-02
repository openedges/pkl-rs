//! Shared static import-graph glob resolver for [`NativeHost`].
//!
//! Mirrors Apple Pkl 0.33.1 `GlobResolver.java` and `VmImportAnalyzer.java` for
//! `import*(...)` patterns across `file:`, `package:`, `projectpackage:`,
//! external readers, and custom globbable readers. Wildcards are parsed only
//! from `glob_info.authored` (never from percent-decoded ancestor directory
//! segments of `glob_info.base_uri`), literal leaves use `HasElement`, leading
//! `..` segments are preserved for security confinement, and `[^...]` treats
//! `^` as literal (only `[!...]` negates).

use crate::driver::NativeHost;
use pkl_runtime::glob::{
    GlobCompletion, GlobHostError, GlobReader, GlobRequest, GlobRequestKind, PathElement,
};
use pkl_runtime::host::security::normalize_security_uri;
use pkl_runtime::java_regex::{Limits, Utf16Regex};
use pkl_runtime::modules::analyze::{FailureCause, PendingGlobInfo};
use pkl_runtime::modules::{
    ModuleCompletion, ModuleHostError, ModuleIdentity, ModuleKey, ModuleKeyId, ModuleRequest,
    ModuleRequestKind, SelectionPhase,
};
use pkl_runtime::source::{SourceCharacter, SourceText};
use pkl_runtime::value::PklString;
use std::collections::HashSet;

const MAX_ANALYSIS_GLOB_LIST_CALLS: u32 = 16384;

fn invalid_glob_error(authored: &PklString, hint: impl Into<PklString>) -> FailureCause {
    FailureCause::Host(ModuleHostError::EvalError {
        message: PklString::from("Invalid glob pattern `")
            .concat(authored)
            .concat(&"`.".into()),
        hint: Some(hint.into()),
    })
}

fn is_regular_path_part(part: &PklString) -> bool {
    !part
        .encode_utf16()
        .any(|unit| matches!(unit, 0x5c | 0x7b | 0x5b | 0x3f | 0x2a))
}

fn split_once_u16(value: &PklString, sep: u16) -> Option<(PklString, PklString)> {
    if let Some(s) = value.as_str()
        && let Ok(ch) = u8::try_from(sep).map(char::from)
    {
        return s
            .split_once(ch)
            .map(|(a, b)| (PklString::from(a), PklString::from(b)));
    }
    let units: Vec<u16> = value.encode_utf16().collect();
    let idx = units.iter().position(|&u| u == sep)?;
    Some((
        PklString::from_utf16(units[..idx].to_vec()),
        PklString::from_utf16(units[idx + 1..].to_vec()),
    ))
}

fn split_u16(value: &PklString, sep: u16) -> Vec<PklString> {
    if let Some(s) = value.as_str()
        && let Ok(ch) = u8::try_from(sep).map(char::from)
    {
        return s.split(ch).map(PklString::from).collect();
    }
    let units: Vec<u16> = value.encode_utf16().collect();
    let mut parts = Vec::new();
    let mut start = 0usize;
    for (idx, &u) in units.iter().enumerate() {
        if u == sep {
            parts.push(PklString::from_utf16(units[start..idx].to_vec()));
            start = idx + 1;
        }
    }
    parts.push(PklString::from_utf16(units[start..].to_vec()));
    parts
}

fn is_absolute_glob_pattern(pattern: &PklString) -> bool {
    split_once_u16(pattern, u16::from(b':')).is_some_and(|(scheme, rest)| {
        !scheme.is_empty()
            && scheme.encode_utf16().all(|u| {
                u8::try_from(u).is_ok_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            })
            && !rest
                .encode_utf16()
                .any(|u| matches!(u, 0x0a | 0x0d | 0x85 | 0x2028 | 0x2029))
    })
}

fn extract_scheme(uri: &PklString) -> Option<PklString> {
    split_once_u16(uri, u16::from(b':')).map(|(scheme, _)| scheme)
}

fn append_str_u16(output: &mut Vec<u16>, text: &str) {
    output.extend(text.encode_utf16());
}

fn consume_character_class(
    input: &[u16],
    start: usize,
    output: &mut Vec<u16>,
    authored: &PklString,
) -> Result<usize, FailureCause> {
    let missing = || invalid_glob_error(authored, "Missing `]` to terminate character class.");
    append_str_u16(output, "[[^/]&&[");
    let mut index = start;
    match input.get(index + 1).copied().unwrap_or(0) {
        0x5e => {
            // `^` at start of glob char class is literal (GlobResolver.java:94-98)
            append_str_u16(output, "\\^");
            index += 1;
        }
        0x21 => {
            // `!` negates (GlobResolver.java:99-103)
            append_str_u16(output, "^");
            index += 1;
        }
        0x5d => {
            // First `]` in char class is literal (GlobResolver.java:104-108)
            output.push(0x5d);
            index += 1;
        }
        0 => return Err(missing()),
        _ => {}
    }
    index += 1;
    if index >= input.len() {
        return Err(missing());
    }
    loop {
        let current = *input.get(index).ok_or_else(missing)?;
        if current == 0x5d {
            append_str_u16(output, "]]");
            return Ok(index);
        }
        if current == 0x5b
            && input
                .get(index + 1)
                .is_some_and(|next| matches!(*next, 0x3a | 0x3d | 0x2e))
        {
            return Err(invalid_glob_error(
                authored,
                "Glob patterns do not support named character classes, collating symbols, nor equivalence class expressions.",
            ));
        }
        if current == 0x2f {
            return Err(invalid_glob_error(
                authored,
                "The character `/` is not valid in a character class.",
            ));
        }
        if current == 0x5c {
            output.extend([0x5c, 0x5c]);
        } else {
            output.push(current);
        }
        index += 1;
    }
}

/// Translates a glob pattern segment to a Java regex pattern matching
/// `GlobResolver.toRegexString` (`GlobResolver.java:152-240`).
fn translate_glob_to_regex(
    pattern: &PklString,
    authored: &PklString,
) -> Result<Vec<u16>, FailureCause> {
    let input: Vec<u16> = pattern.encode_utf16().collect();
    let mut output = Vec::with_capacity(input.len() + 8);
    output.push(u16::from(b'^'));
    let mut in_group = false;
    let mut index = 0;
    while let Some(&unit) = input.get(index) {
        let next = input.get(index + 1).copied().unwrap_or(0);
        match unit {
            0x7b => {
                // `{`
                if in_group {
                    return Err(invalid_glob_error(
                        authored,
                        "Sub-patterns cannot be nested. To fix, remove or escape the inner `{` character.",
                    ));
                }
                in_group = true;
                append_str_u16(&mut output, "(?:(?:");
            }
            0x7d if in_group => {
                // `}`
                in_group = false;
                append_str_u16(&mut output, "))");
            }
            0x2c if in_group => {
                // `,`
                append_str_u16(&mut output, ")|(?:");
            }
            0x5c => {
                // `\`
                if next == 0 {
                    return Err(invalid_glob_error(
                        authored,
                        "The backslash (`\\`) is the escape character, and cannot terminate a glob pattern.",
                    ));
                }
                if !matches!(next, 0x3f | 0x2a | 0x5b | 0x7b | 0x5c) {
                    let hint = PklString::from("Invalid escape character `\\")
                        .concat(&PklString::from_utf16(vec![next]))
                        .concat(&"`.".into());
                    return Err(invalid_glob_error(authored, hint));
                }
                output.extend([0x5c, next]);
                index += 1;
            }
            0x5b => {
                // `[`
                index = consume_character_class(&input, index, &mut output, authored)?;
            }
            0x3f | 0x2a | 0x2b | 0x40 | 0x21 if next == 0x28 => {
                // `?(`, `*(`, `+(`, `@(`, `!(`
                return Err(invalid_glob_error(
                    authored,
                    "Extended globbing features are not supported.",
                ));
            }
            0x3f => append_str_u16(&mut output, "."),
            0x2a if next == 0x2a => {
                append_str_u16(&mut output, ".*");
                index += 1;
            }
            0x2a => append_str_u16(&mut output, "[^/]*"),
            // Upstream GlobResolver.java:216-222 shares `+`/`@` -> `\+`.
            0x2b | 0x40 => append_str_u16(&mut output, "\\+"),
            0x2e | 0x28 | 0x25 | 0x5e | 0x24 | 0x7c => output.extend([0x5c, unit]),
            _ => output.push(unit),
        }
        index += 1;
    }
    if in_group {
        return Err(invalid_glob_error(
            authored,
            "invalidGlobUnclosedSubpattern",
        ));
    }
    output.push(u16::from(b'$'));
    Ok(output)
}

struct GlobPattern(Utf16Regex);

impl GlobPattern {
    fn compile(part: &PklString, authored: &PklString) -> Result<Self, FailureCause> {
        let regex_units = translate_glob_to_regex(part, authored)?;
        let compiled = Utf16Regex::with_flags(&regex_units, "")
            .map_err(|err| invalid_glob_error(authored, err.to_string()))?;
        Ok(Self(compiled))
    }

    fn matches(&self, candidate: &PklString) -> Result<bool, FailureCause> {
        let units: Vec<u16> = candidate.encode_utf16().collect();
        self.0
            .captures_entire(&units, Limits::default())
            .map(|matched| matched.is_some())
            .map_err(|err| {
                FailureCause::Host(ModuleHostError::EvalError {
                    message: format!("Glob regex execution failed: {err}").into(),
                    hint: None,
                })
            })
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes valid `%XX` byte runs in an absolute URI path/fragment component,
/// mirroring Java `URI.getPath()` / `URI.getFragment()`.
fn percent_decode_uri_component(raw: &PklString) -> PklString {
    if let Some(s) = raw.as_str() {
        if !s.as_bytes().contains(&b'%') {
            return raw.clone();
        }
        let bytes = s.as_bytes();
        let mut out = String::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%'
                && i + 2 < bytes.len()
                && hex_nibble(bytes[i + 1]).is_some()
                && hex_nibble(bytes[i + 2]).is_some()
            {
                let mut run = Vec::new();
                while i + 2 < bytes.len()
                    && bytes[i] == b'%'
                    && let (Some(hi), Some(lo)) =
                        (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
                {
                    run.push((hi << 4) | lo);
                    i += 3;
                }
                out.push_str(&String::from_utf8_lossy(&run));
            } else {
                let ch = s[i..].chars().next().expect("valid UTF-8 char");
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        return PklString::from(out);
    }
    raw.clone()
}

fn is_java_space(c: char) -> bool {
    matches!(
        c,
        '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

fn permits_opaque_char(c: char) -> bool {
    if c.is_ascii_alphanumeric() || "_-!.~'()*;/:@&=+$,?[]".contains(c) {
        return true;
    }
    if !c.is_ascii() {
        return !c.is_control() && !is_java_space(c);
    }
    false
}

/// Builds `new URI(scheme, elem.getName(), null)` matching `GlobResolver.java:253`
/// and `pkl_runtime::host::resources::glob::opaque_element`.
fn build_opaque_element_uri(scheme: &PklString, name: &PklString) -> PklString {
    let source = SourceText::from(name.clone());
    let mut units: Vec<u16> = scheme.encode_utf16().collect();
    units.push(u16::from(b':'));
    for (_, ch) in source.characters() {
        match ch {
            SourceCharacter::Surrogate(unit) => units.push(unit),
            SourceCharacter::Scalar(c) if permits_opaque_char(c) && c != '%' => {
                let mut buf = [0u16; 2];
                units.extend_from_slice(c.encode_utf16(&mut buf));
            }
            SourceCharacter::Scalar(c) => {
                let mut buf = [0u8; 4];
                for byte in c.encode_utf8(&mut buf).bytes() {
                    let esc = format!("%{byte:02X}");
                    units.extend(esc.encode_utf16());
                }
            }
        }
    }
    PklString::from_utf16(units)
}

/// Splits an authored glob pattern into `(base_path, wildcard_parts)` matching
/// `GlobResolver.splitGlobPatternIntoBaseAndWildcards` (`GlobResolver.java:449-479`).
///
/// For relative patterns (`has_absolute_glob == false`), only `authored` is split;
/// enclosing directory segments in `base_uri` are never decoded or glob-expanded.
fn split_glob_pattern(
    authored: &PklString,
    has_absolute_glob: bool,
    has_fragment_paths: bool,
) -> Result<(PklString, Vec<PklString>), FailureCause> {
    let mut base_prefix = String::new();
    let effective = if has_absolute_glob {
        if has_fragment_paths {
            let Some((before_hash, fragment)) = split_once_u16(authored, u16::from(b'#')) else {
                return Err(invalid_glob_error(
                    authored,
                    "Fragment-path glob URI requires a `#` fragment.",
                ));
            };
            base_prefix.push_str(&before_hash.to_java_utf8());
            base_prefix.push('#');
            percent_decode_uri_component(&fragment)
        } else {
            let Some((scheme_part, rest)) = split_once_u16(authored, u16::from(b':')) else {
                return Err(invalid_glob_error(authored, "Invalid absolute glob URI."));
            };
            let scheme = scheme_part.to_java_utf8();
            let rest_str = rest.to_java_utf8();
            if !rest_str.starts_with('/') {
                return Err(invalid_glob_error(
                    authored,
                    format!(
                        "Scheme `{scheme}` requires a hierarchical path (there must be a `/` after the first colon)."
                    ),
                ));
            }
            if let Some(after_slashes) = rest_str.strip_prefix("//") {
                let auth_end = after_slashes
                    .find(['/', '?', '#'])
                    .unwrap_or(after_slashes.len());
                let authority = &after_slashes[..auth_end];
                let tail = &after_slashes[auth_end..];
                let path_end = tail.find(['?', '#']).unwrap_or(tail.len());
                let raw_path = &tail[..path_end];
                base_prefix.push_str(&scheme);
                base_prefix.push_str("://");
                base_prefix.push_str(authority);
                percent_decode_uri_component(&PklString::from(raw_path))
            } else {
                let path_end = rest_str.find(['?', '#']).unwrap_or(rest_str.len());
                let raw_path = &rest_str[..path_end];
                base_prefix.push_str(&scheme);
                base_prefix.push(':');
                percent_decode_uri_component(&PklString::from(raw_path))
            }
        }
    } else {
        authored.clone()
    };

    let mut parts = split_u16(&effective, u16::from(b'/'));
    if !effective.is_empty() {
        while parts.last().is_some_and(PklString::is_empty) {
            parts.pop();
        }
    }
    let first_wildcard = parts
        .iter()
        .position(|part| !is_regular_path_part(part))
        .unwrap_or(parts.len());

    let mut base_path = PklString::from(base_prefix);
    for part in &parts[..first_wildcard] {
        let segment = if has_absolute_glob {
            pkl_runtime::host::quote_uri_path(part)
        } else {
            part.clone()
        };
        base_path = base_path.concat(&segment).concat(&"/".into());
    }
    let wildcard_parts = parts.split_off(first_wildcard);
    Ok((base_path, wildcard_parts))
}

fn encode_child_element_segment(name: &PklString) -> PklString {
    let quoted = pkl_runtime::host::quote_uri_path(name);
    if let Some(s) = quoted.as_str()
        && !s.contains('/')
    {
        return quoted;
    }
    let s = quoted.to_java_utf8();
    if s.contains('/') {
        PklString::from(s.replace('/', "%2F"))
    } else {
        quoted
    }
}

/// Appends a single child `PathElement` name returned by `listElements` onto an
/// already-resolved directory URI without reparsing the child as a URI scheme.
fn resolve_child_element_uri(
    normalized_base_uri: &PklString,
    name: &PklString,
    is_directory: bool,
) -> PklString {
    let mut out = if normalized_base_uri.ends_with("/") {
        normalized_base_uri.clone()
    } else {
        normalized_base_uri.concat(&"/".into())
    };
    out = out.concat(&encode_child_element_segment(name));
    if is_directory {
        out = out.concat(&"/".into());
    }
    normalize_security_uri(&out, true)
}

/// Resolves a regular (non-wildcard) glob segment (including `.` or `..`) against
/// `base_uri`, preserving unresolved leading `..` segments for confinement checks.
fn resolve_regular_segment_uri(
    base_uri: &PklString,
    segment: &PklString,
    is_directory: bool,
    has_fragment_paths: bool,
) -> Result<PklString, FailureCause> {
    let quoted = pkl_runtime::host::quote_uri_path(segment);
    let mut rel = if is_directory {
        quoted.concat(&"/".into())
    } else {
        quoted
    };
    if !has_fragment_paths
        && let Some(s) = rel.as_str()
        && let Some(colon) = s.find(':')
        && !s[..colon].contains('/')
    {
        rel = PklString::from("./").concat(&rel);
    }
    if has_fragment_paths
        && let Some((prefix, fragment)) = split_once_u16(base_uri, u16::from(b'#'))
    {
        let resolved_frag = resolve_fragment_relative(&fragment, &rel);
        let combined = prefix.concat(&"#".into()).concat(&resolved_frag);
        return Ok(normalize_security_uri(&combined, true));
    }
    pkl_runtime::host::resolve_module_key_uri(&rel, base_uri)
        .map(|resolved| normalize_security_uri(&resolved, true))
        .map_err(|err| {
            FailureCause::Host(ModuleHostError::EvalError {
                message: err.message.clone(),
                hint: err.hint.clone(),
            })
        })
}

fn resolve_fragment_relative(base_fragment: &PklString, rel: &PklString) -> PklString {
    let rel_str = rel.to_java_utf8();
    let combined = if rel_str.starts_with('/') {
        rel_str
    } else {
        let base_str = base_fragment.to_java_utf8();
        let dir = match base_str.rfind('/') {
            Some(idx) => &base_str[..=idx],
            None => "/",
        };
        format!("{dir}{rel_str}")
    };
    let normalized = pkl_runtime::host::security::normalize_raw_path(&combined, false);
    if combined.ends_with('/') && !normalized.ends_with('/') {
        PklString::from(format!("{normalized}/"))
    } else {
        PklString::from(normalized)
    }
}

fn query_is_globbable(host: &NativeHost, key: &ModuleKey) -> Result<bool, FailureCause> {
    let req = GlobRequest {
        id: 2,
        kind: GlobRequestKind::IsGlobbable {
            reader: GlobReader::Module(key.clone()),
        },
    };
    match host.handle_glob_request(&req) {
        GlobCompletion::Globbable(Ok(v)) => Ok(v),
        GlobCompletion::Globbable(Err(GlobHostError::Failure(err))) => Err(FailureCause::Host(err)),
        GlobCompletion::Globbable(Err(GlobHostError::ReaderNotFound)) => Ok(false),
        _ => Ok(false),
    }
}

fn query_is_hierarchical(host: &NativeHost, key: &ModuleKey) -> Result<bool, FailureCause> {
    let req = GlobRequest {
        id: 3,
        kind: GlobRequestKind::IsHierarchical {
            reader: GlobReader::Module(key.clone()),
        },
    };
    match host.handle_glob_request(&req) {
        GlobCompletion::Hierarchical(Ok(v)) => Ok(v),
        GlobCompletion::Hierarchical(Err(GlobHostError::Failure(err))) => {
            Err(FailureCause::Host(err))
        }
        GlobCompletion::Hierarchical(Err(GlobHostError::ReaderNotFound)) => Ok(false),
        _ => Ok(false),
    }
}

fn query_has_fragment_paths(host: &NativeHost, key: &ModuleKey) -> Result<bool, FailureCause> {
    let req = ModuleRequest {
        id: 4,
        kind: ModuleRequestKind::QueryFragmentPaths { key: key.clone() },
    };
    match host.handle_module_request(&req) {
        ModuleCompletion::FragmentPaths(Ok(v)) => Ok(v),
        ModuleCompletion::FragmentPaths(Err(ModuleHostError::Unsupported(_))) => Ok(false),
        ModuleCompletion::FragmentPaths(Err(err)) => Err(FailureCause::Host(err)),
        _ => Ok(false),
    }
}

fn query_has_element(
    host: &NativeHost,
    key: &ModuleKey,
    element_uri: &PklString,
) -> Result<bool, FailureCause> {
    let req = ModuleRequest {
        id: 5,
        kind: ModuleRequestKind::HasElement {
            key: Some(key.clone()),
            module: ModuleIdentity {
                original_uri: key.uri.clone(),
                resolved_uri: key.uri.clone(),
            },
            element_uri: element_uri.clone(),
        },
    };
    match host.handle_module_request(&req) {
        ModuleCompletion::HasElement(Ok(v)) => Ok(v),
        ModuleCompletion::HasElement(Err(err)) => Err(FailureCause::Host(err)),
        _ => Ok(false),
    }
}

fn query_list_elements(
    host: &NativeHost,
    key: &ModuleKey,
    uri: &PklString,
) -> Result<Vec<PathElement>, FailureCause> {
    let req = GlobRequest {
        id: 6,
        kind: GlobRequestKind::ListElements {
            reader: GlobReader::Module(key.clone()),
            uri: uri.clone(),
        },
    };
    match host.handle_glob_request(&req) {
        GlobCompletion::Elements(Ok(mut elements)) => {
            // Exact Java PathElement.comparator: files first, then UTF-16 name order.
            elements.sort_by(|a, b| {
                a.is_directory
                    .cmp(&b.is_directory)
                    .then_with(|| a.name.cmp(&b.name))
            });
            Ok(elements)
        }
        GlobCompletion::Elements(Err(GlobHostError::Failure(err))) => Err(FailureCause::Host(err)),
        GlobCompletion::Elements(Err(GlobHostError::ReaderNotFound)) => Ok(Vec::new()),
        _ => Ok(Vec::new()),
    }
}

fn resolve_base_uri(
    host: &NativeHost,
    enclosing_key: &ModuleKey,
    base_path: &PklString,
    has_absolute_glob: bool,
) -> Result<PklString, FailureCause> {
    if has_absolute_glob {
        return Ok(base_path.clone());
    }
    let req = ModuleRequest {
        id: 7,
        kind: ModuleRequestKind::ResolveImportUri {
            key: enclosing_key.clone(),
            authored_uri: base_path.clone(),
        },
    };
    match host.handle_module_request(&req) {
        ModuleCompletion::ImportUri(Ok(uri)) => Ok(uri),
        ModuleCompletion::ImportUri(Err(err)) => Err(FailureCause::Host(err)),
        _ => pkl_runtime::host::resolve_module_key_uri(base_path, &enclosing_key.uri).map_err(
            |err| {
                FailureCause::Host(ModuleHostError::EvalError {
                    message: err.message.clone(),
                    hint: err.hint.clone(),
                })
            },
        ),
    }
}

struct HierarchicalState<'a, E, F> {
    host: &'a NativeHost,
    target_key: &'a ModuleKey,
    authored: &'a PklString,
    has_fragment_paths: bool,
    list_calls: u32,
    seen: HashSet<PklString>,
    results: Vec<PklString>,
    check_abort: F,
    _marker: std::marker::PhantomData<E>,
}

struct ExpandFrame {
    normalized_base: PklString,
    elements: std::vec::IntoIter<PathElement>,
}

impl<'a, E, F> HierarchicalState<'a, E, F>
where
    F: FnMut() -> Result<(), E>,
{
    fn record(&mut self, uri: PklString) {
        if self.seen.insert(uri.clone()) {
            self.results.push(uri);
        }
    }

    fn push_expand_frame(
        &mut self,
        stack: &mut Vec<ExpandFrame>,
        base_uri: &PklString,
    ) -> Result<Result<(), FailureCause>, E> {
        (self.check_abort)()?;
        let prev = self.list_calls;
        self.list_calls = self.list_calls.saturating_add(1);
        if prev > MAX_ANALYSIS_GLOB_LIST_CALLS {
            return Ok(Err(invalid_glob_error(
                self.authored,
                "The glob pattern is too complex.",
            )));
        }
        let normalized_base = normalize_security_uri(base_uri, true);
        let elements = match query_list_elements(self.host, self.target_key, &normalized_base) {
            Ok(el) => el,
            Err(cause) => return Ok(Err(cause)),
        };
        stack.push(ExpandFrame {
            normalized_base,
            elements: elements.into_iter(),
        });
        Ok(Ok(()))
    }

    fn expand_part(
        &mut self,
        pattern: &GlobPattern,
        base_uri: &PklString,
        is_globstar: bool,
        matched: &mut Vec<(PklString, bool)>,
    ) -> Result<Result<(), FailureCause>, E> {
        // Explicit heap frame stack preserves exact DFS traversal and `list_calls` ordering
        // without unbounded Rust stack recursion on deep or cyclic custom globbable readers.
        let mut stack = Vec::new();
        if let Err(cause) = self.push_expand_frame(&mut stack, base_uri)? {
            return Ok(Err(cause));
        }
        while let Some(frame) = stack.last_mut() {
            let Some(element) = frame.elements.next() else {
                stack.pop();
                continue;
            };
            (self.check_abort)()?;
            let is_match = match pattern.matches(&element.name) {
                Ok(m) => m,
                Err(cause) => return Ok(Err(cause)),
            };
            if is_match {
                let elem_uri = resolve_child_element_uri(
                    &frame.normalized_base,
                    &element.name,
                    element.is_directory,
                );
                matched.push((elem_uri, element.is_directory));
            }
            if element.is_directory && is_globstar {
                let dir_uri =
                    resolve_child_element_uri(&frame.normalized_base, &element.name, true);
                if let Err(cause) = self.push_expand_frame(&mut stack, &dir_uri)? {
                    return Ok(Err(cause));
                }
            }
        }
        Ok(Ok(()))
    }

    fn resolve(
        &mut self,
        glob_parts: &[PklString],
        start_idx: usize,
        start_base_uri: &PklString,
    ) -> Result<Result<(), FailureCause>, E> {
        let mut worklist = vec![(start_idx, start_base_uri.clone())];
        while let Some((idx, base_uri)) = worklist.pop() {
            (self.check_abort)()?;
            let is_leaf = idx + 1 == glob_parts.len();
            let pattern_part = &glob_parts[idx];
            if is_regular_path_part(pattern_part) {
                if is_leaf {
                    let candidate = match resolve_regular_segment_uri(
                        &base_uri,
                        pattern_part,
                        false,
                        self.has_fragment_paths,
                    ) {
                        Ok(u) => u,
                        Err(cause) => return Ok(Err(cause)),
                    };
                    match query_has_element(self.host, self.target_key, &candidate) {
                        Ok(true) => self.record(candidate),
                        Ok(false) => {}
                        Err(cause) => return Ok(Err(cause)),
                    }
                } else {
                    let next_base = match resolve_regular_segment_uri(
                        &base_uri,
                        pattern_part,
                        true,
                        self.has_fragment_paths,
                    ) {
                        Ok(u) => u,
                        Err(cause) => return Ok(Err(cause)),
                    };
                    worklist.push((idx + 1, next_base));
                }
            } else {
                let pattern = match GlobPattern::compile(pattern_part, self.authored) {
                    Ok(p) => p,
                    Err(cause) => return Ok(Err(cause)),
                };
                let is_globstar = pattern_part.contains("**");
                let mut matched = Vec::new();
                if let Err(cause) =
                    self.expand_part(&pattern, &base_uri, is_globstar, &mut matched)?
                {
                    return Ok(Err(cause));
                }
                if is_leaf {
                    for (elem_uri, _) in matched {
                        self.record(elem_uri);
                    }
                } else {
                    for (elem_uri, is_dir) in matched.into_iter().rev() {
                        if is_dir {
                            worklist.push((idx + 1, elem_uri));
                        }
                    }
                }
            }
        }
        Ok(Ok(()))
    }
}

/// Resolves a `PendingGlobInfo` emitted by `ImportGraphAnalysis` against `host`,
/// enforcing module security policy and checking `check_abort` before every I/O step.
pub fn resolve_analysis_glob<E>(
    host: &NativeHost,
    glob_info: &PendingGlobInfo,
    mut check_abort: impl FnMut() -> Result<(), E>,
) -> Result<Result<Vec<PklString>, FailureCause>, E> {
    check_abort()?;

    // 1. Select the target ModuleKey (matches `VmImportAnalyzer.java:104-106`).
    let select_req = ModuleRequest {
        id: 1,
        kind: ModuleRequestKind::SelectKey {
            id: ModuleKeyId(1),
            uri: glob_info.pattern_uri.clone(),
            phase: SelectionPhase::RuntimeImport,
        },
    };
    let target_key = match host.handle_module_request(&select_req) {
        ModuleCompletion::KeySelected(Ok(key)) => key,
        ModuleCompletion::KeySelected(Err(err)) => return Ok(Err(FailureCause::Host(err))),
        _ => return Ok(Err(FailureCause::Host(ModuleHostError::NoLoader))),
    };

    // 2. Check globbability (`ImportGlobNode.java:80-84`).
    let globbable = match query_is_globbable(host, &target_key) {
        Ok(v) => v,
        Err(cause) => return Ok(Err(cause)),
    };
    if !globbable {
        let scheme = extract_scheme(&glob_info.pattern_uri)
            .map(|s| s.to_java_utf8())
            .unwrap_or_default();
        return Ok(Err(FailureCause::Host(ModuleHostError::EvalError {
            message: format!(
                "Cannot glob URI `{}` because scheme `{scheme}` is not globbable.",
                glob_info.pattern_uri
            )
            .into(),
            hint: None,
        })));
    }

    // 3. Check hierarchical vs opaque reader (`GlobResolver.java:507`).
    let is_hierarchical = match query_is_hierarchical(host, &target_key) {
        Ok(v) => v,
        Err(cause) => return Ok(Err(cause)),
    };
    let has_absolute_glob = is_absolute_glob_pattern(&glob_info.authored);

    let matched_uris = if is_hierarchical {
        let has_fragment_paths = match query_has_fragment_paths(host, &target_key) {
            Ok(v) => v,
            Err(cause) => return Ok(Err(cause)),
        };
        let (base_path, glob_parts) =
            match split_glob_pattern(&glob_info.authored, has_absolute_glob, has_fragment_paths) {
                Ok(split) => split,
                Err(cause) => return Ok(Err(cause)),
            };

        if glob_parts.is_empty() {
            // Short-circuit for literal glob with no wildcards (`GlobResolver.java:512-523`).
            let resolved = if has_absolute_glob {
                glob_info.authored.clone()
            } else {
                match resolve_base_uri(host, &glob_info.target_key.key, &glob_info.authored, false)
                {
                    Ok(u) => u,
                    Err(cause) => return Ok(Err(cause)),
                }
            };
            let normalized = normalize_security_uri(&resolved, true);
            match query_has_element(host, &target_key, &normalized) {
                Ok(true) => vec![normalized],
                Ok(false) => Vec::new(),
                Err(cause) => return Ok(Err(cause)),
            }
        } else {
            let base_uri = match resolve_base_uri(
                host,
                &glob_info.target_key.key,
                &base_path,
                has_absolute_glob,
            ) {
                Ok(u) => u,
                Err(cause) => return Ok(Err(cause)),
            };
            let mut state = HierarchicalState {
                host,
                target_key: &target_key,
                authored: &glob_info.authored,
                has_fragment_paths,
                list_calls: 0,
                seen: HashSet::new(),
                results: Vec::new(),
                check_abort: &mut check_abort,
                _marker: std::marker::PhantomData,
            };
            if let Err(cause) = state.resolve(&glob_parts, 0, &base_uri)? {
                return Ok(Err(cause));
            }
            state.results
        }
    } else {
        // Opaque globbable reader (`GlobResolver.java:242-262, 546-559`).
        let pattern = match GlobPattern::compile(&glob_info.authored, &glob_info.authored) {
            Ok(p) => p,
            Err(cause) => return Ok(Err(cause)),
        };
        let glob_uri = if has_absolute_glob {
            let authored_str = glob_info.authored.to_java_utf8();
            if authored_str
                .split_once(':')
                .is_none_or(|(_, ssp)| ssp.is_empty())
            {
                return Ok(Err(invalid_glob_error(
                    &glob_info.authored,
                    "Opaque glob URI must have a non-empty scheme-specific part.",
                )));
            }
            glob_info.authored.clone()
        } else {
            let scheme = extract_scheme(&glob_info.base_uri)
                .or_else(|| extract_scheme(&glob_info.pattern_uri))
                .unwrap_or_default();
            scheme.concat(&":dummy".into())
        };
        let scheme = extract_scheme(&glob_uri).unwrap_or_default();
        check_abort()?;
        let elements = match query_list_elements(host, &target_key, &glob_uri) {
            Ok(el) => el,
            Err(cause) => return Ok(Err(cause)),
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for elem in elements {
            check_abort()?;
            let resolved_uri = build_opaque_element_uri(&scheme, &elem.name);
            let is_match = match pattern.matches(&resolved_uri) {
                Ok(m) => m,
                Err(cause) => return Ok(Err(cause)),
            };
            if is_match && seen.insert(resolved_uri.clone()) {
                out.push(resolved_uri);
            }
        }
        out
    };

    for uri in &matched_uris {
        check_abort()?;
        if let Err(err) = host.check_resolve_module(uri) {
            return Ok(Err(FailureCause::Host(err)));
        }
    }
    Ok(Ok(matched_uris))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glob_matches(pattern: &str, candidate: &str) -> Result<bool, FailureCause> {
        let p = PklString::from(pattern);
        let compiled = GlobPattern::compile(&p, &p)?;
        compiled.matches(&PklString::from(candidate))
    }

    #[test]
    fn glob_pattern_matches_apple_pkl_0_33_1_semantics() {
        assert!(glob_matches("*.pkl", "a.pkl").unwrap());
        assert!(!glob_matches("*.pkl", "a.txt").unwrap());
        assert!(glob_matches("{a,b}.pkl", "a.pkl").unwrap());
        assert!(glob_matches("{a,b}.pkl", "b.pkl").unwrap());
        assert!(!glob_matches("{a,b}.pkl", "c.pkl").unwrap());
        assert!(glob_matches("item?.pkl", "item1.pkl").unwrap());
        assert!(glob_matches("item[a-c].pkl", "itemb.pkl").unwrap());
        // `!` negates in character classes; `^` is literal (`GlobResolver.java:94-103`)!
        assert!(!glob_matches("item[!a-c].pkl", "itemb.pkl").unwrap());
        assert!(glob_matches("item[!a-c].pkl", "itemz.pkl").unwrap());
        assert!(glob_matches("thing[^0-9]", "thing^").unwrap());
        assert!(glob_matches("thing[^0-9]", "thing0").unwrap());
        assert!(!glob_matches("thing[^0-9]", "thinga").unwrap());
        // Escapes
        assert!(glob_matches("\\[foo].pkl", "[foo].pkl").unwrap());
        assert!(glob_matches("\\{foo}.pkl", "{foo}.pkl").unwrap());
        assert!(glob_matches("\\\\foo", "\\foo").unwrap());
        // Leading `]` inside char class is literal
        assert!(glob_matches("[]a]", "]").unwrap());
        assert!(glob_matches("[]a]", "a").unwrap());
    }

    #[test]
    fn glob_pattern_rejects_invalid_syntax() {
        // Nested braces
        assert!(glob_matches("{foo{bar}}.pkl", "foobar.pkl").is_err());
        // Unclosed brace (also triggers for cross-`/` braces like `{a/b,c/d}` after split!)
        assert!(glob_matches("{a", "a").is_err());
        // Unclosed character class
        assert!(glob_matches("thing[", "thinga").is_err());
        assert!(glob_matches("thing[!", "thinga").is_err());
        assert!(glob_matches("thing[^", "thinga").is_err());
        assert!(glob_matches("thing[]", "thing]").is_err());
        // Slash in character class
        assert!(glob_matches("thing[a/b]", "thinga").is_err());
        // POSIX character classes
        assert!(glob_matches("[[:alpha:]]", "a").is_err());
        assert!(glob_matches("[[=a=]]", "a").is_err());
        assert!(glob_matches("[[.ch.]]", "c").is_err());
        // Extglobs
        for ext in ["?(a|b)", "!(a|b)", "+(a|b)", "@(a|b)", "*(a|b)"] {
            assert!(glob_matches(ext, "a").is_err(), "extglob {ext} must fail");
        }
        // Invalid / trailing escapes
        assert!(glob_matches("foo\\", "foo").is_err());
        assert!(glob_matches("\\a", "a").is_err());
    }

    #[test]
    fn split_glob_pattern_preserves_dotdot_and_ignores_enclosing_dir() {
        let (base, parts) = split_glob_pattern(&"*.pkl".into(), false, false).unwrap();
        assert_eq!(base, "");
        assert_eq!(parts, vec![PklString::from("*.pkl")]);

        // Cross-`/` brace splits into `{sub` + `a,top}.pkl`, so compiling `{sub` rejects it!
        let (base, parts) = split_glob_pattern(&"{sub/a,top}.pkl".into(), false, false).unwrap();
        assert_eq!(base, "");
        assert_eq!(
            parts,
            vec![PklString::from("{sub"), PklString::from("a,top}.pkl")]
        );
        assert!(GlobPattern::compile(&parts[0], &"{sub/a,top}.pkl".into()).is_err());

        // Leading `..` in projectpackage fragment is preserved as regular path parts
        let (base, parts) = split_glob_pattern(
            &"projectpackage://example.com/a@1.0.0#/../one.pkl".into(),
            true,
            true,
        )
        .unwrap();
        assert_eq!(base, "projectpackage://example.com/a@1.0.0#/../one.pkl/");
        assert!(parts.is_empty());
    }

    #[test]
    fn analyze_import_graph_ignores_enclosing_metachars_and_enforces_glob_resolver_parity() {
        use crate::driver::{CustomModuleReader, NativeHostConfig, NativeHostExtensions};
        use pkl_runtime::modules::{ModuleSource, ResolvedModule};
        use pkl_runtime::source::SourceText;
        use std::sync::{Arc, Mutex};

        let base = std::env::temp_dir().join(format!(
            "pkl-analyze-glob-w1a-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let bracket_dir = base.join("my[1]");
        let decoy_bracket = base.join("my1");
        let brace_dir = base.join("proj{a,b}");
        let decoy_a = base.join("proja");
        let decoy_b = base.join("projb");
        for d in [&bracket_dir, &decoy_bracket, &brace_dir, &decoy_a, &decoy_b] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(bracket_dir.join("main.pkl"), "import* \"*.pkl\"\n").unwrap();
        std::fs::write(bracket_dir.join("sib.pkl"), "x = 1\n").unwrap();
        std::fs::write(decoy_bracket.join("decoy.pkl"), "x = 9\n").unwrap();

        std::fs::write(brace_dir.join("main.pkl"), "import* \"*.pkl\"\n").unwrap();
        std::fs::write(brace_dir.join("inside.pkl"), "x = 2\n").unwrap();
        std::fs::write(decoy_a.join("leak_a.pkl"), "x = 10\n").unwrap();
        std::fs::write(decoy_b.join("leak_b.pkl"), "x = 11\n").unwrap();

        // 1. P1: Enclosing `my[1]` directory under `rootDir = my[1]` must NOT escape `rootDir`
        //    or match sibling `my1/`.
        let canon_bracket = bracket_dir.canonicalize().unwrap();
        let bracket_main_uri = crate::path_to_file_uri(&canon_bracket.join("main.pkl"));
        let bracket_sib_uri = crate::path_to_file_uri(&canon_bracket.join("sib.pkl"));
        let host_bracket = NativeHost::new(NativeHostConfig {
            root_dir: Some(canon_bracket.clone()),
            ..Default::default()
        })
        .unwrap();
        let graph = host_bracket
            .analyze_import_graph(vec![bracket_main_uri.clone()])
            .expect("bracketed enclosing dir under rootDir must succeed");
        let node = graph
            .nodes
            .iter()
            .find(|n| n.uri == bracket_main_uri)
            .expect("main node");
        assert!(
            node.imports.contains(&bracket_sib_uri),
            "{:?}",
            node.imports
        );
        assert!(
            !node
                .imports
                .iter()
                .any(|u| u.to_java_utf8().contains("decoy.pkl")),
            "must not match my1/decoy.pkl: {:?}",
            node.imports
        );

        // 2. P1: Enclosing `proj{a,b}` directory must NOT brace-expand into `proja/` or `projb/`.
        let canon_brace = brace_dir.canonicalize().unwrap();
        let brace_main_uri = crate::path_to_file_uri(&canon_brace.join("main.pkl"));
        let brace_inside_uri = crate::path_to_file_uri(&canon_brace.join("inside.pkl"));
        let host_default = NativeHost::new(NativeHostConfig::default()).unwrap();
        let graph = host_default
            .analyze_import_graph(vec![brace_main_uri.clone()])
            .expect("braced enclosing dir must succeed");
        let node = graph
            .nodes
            .iter()
            .find(|n| n.uri == brace_main_uri)
            .expect("brace main node");
        assert!(
            node.imports.contains(&brace_inside_uri),
            "{:?}",
            node.imports
        );
        assert!(
            !node
                .imports
                .iter()
                .any(|u| u.to_java_utf8().contains("leak_")),
            "must not expand enclosing braces into sibling dirs: {:?}",
            node.imports
        );

        // 3. P2: Literal leaf uses `HasElement` -> works when `allowedModules` only permits `.pkl`
        //    files (not parent dirs) AND preserves valid in-`rootDir` symlinks.
        let leaf_dir = base.join("leaf_case");
        std::fs::create_dir_all(&leaf_dir).unwrap();
        std::fs::write(leaf_dir.join("main.pkl"), "import* \"target.pkl\"\n").unwrap();
        std::fs::write(leaf_dir.join("target.pkl"), "ok = true\n").unwrap();
        let canon_leaf = leaf_dir.canonicalize().unwrap();
        let leaf_main_uri = crate::path_to_file_uri(&canon_leaf.join("main.pkl"));
        let leaf_target_uri = crate::path_to_file_uri(&canon_leaf.join("target.pkl"));
        let host_pkl_only = NativeHost::new(NativeHostConfig {
            allowed_modules: Some(vec!["^file:///.*\\.pkl$".into(), "pkl:".into()]),
            root_dir: Some(canon_leaf.clone()),
            ..Default::default()
        })
        .unwrap();
        let graph = host_pkl_only
            .analyze_import_graph(vec![leaf_main_uri.clone()])
            .expect("literal leaf import* must succeed with .pkl-only allowedModules");
        let node = graph
            .nodes
            .iter()
            .find(|n| n.uri == leaf_main_uri)
            .expect("leaf main");
        assert_eq!(node.imports, vec![leaf_target_uri.clone()]);

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(canon_leaf.join("target.pkl"), canon_leaf.join("link.pkl"))
                .unwrap();
            std::fs::write(canon_leaf.join("sym_main.pkl"), "import* \"link.pkl\"\n").unwrap();
            let sym_main_uri = crate::path_to_file_uri(&canon_leaf.join("sym_main.pkl"));
            let sym_link_uri = crate::path_to_file_uri(&canon_leaf.join("link.pkl"));
            let graph = host_pkl_only
                .analyze_import_graph(vec![sym_main_uri.clone()])
                .expect("literal leaf symlink inside rootDir must succeed via HasElement");
            let node = graph
                .nodes
                .iter()
                .find(|n| n.uri == sym_main_uri)
                .expect("sym main");
            assert_eq!(node.imports, vec![sym_link_uri]);
        }

        // 4. P2: `[^...]` treats `^` as literal, `[!...]` negates.
        let cc_dir = base.join("cc_case");
        std::fs::create_dir_all(&cc_dir).unwrap();
        std::fs::write(cc_dir.join("c^.pkl"), "v = 1\n").unwrap();
        std::fs::write(cc_dir.join("c0.pkl"), "v = 2\n").unwrap();
        std::fs::write(cc_dir.join("cz.pkl"), "v = 3\n").unwrap();
        std::fs::write(cc_dir.join("caret.pkl"), "import* \"c[^0].pkl\"\n").unwrap();
        std::fs::write(cc_dir.join("bang.pkl"), "import* \"c[!0].pkl\"\n").unwrap();
        let canon_cc = cc_dir.canonicalize().unwrap();
        let caret_uri = crate::path_to_file_uri(&canon_cc.join("caret.pkl"));
        let bang_uri = crate::path_to_file_uri(&canon_cc.join("bang.pkl"));
        let g_caret = host_default
            .analyze_import_graph(vec![caret_uri.clone()])
            .unwrap();
        let caret_imports: Vec<String> = g_caret
            .nodes
            .iter()
            .find(|n| n.uri == caret_uri)
            .unwrap()
            .imports
            .iter()
            .map(|u| u.to_java_utf8())
            .collect();
        assert_eq!(caret_imports.len(), 2, "{caret_imports:?}");
        assert!(caret_imports.iter().any(|u| u.ends_with("c0.pkl")));
        assert!(caret_imports.iter().any(|u| u.ends_with("c%5E.pkl")));

        let g_bang = host_default
            .analyze_import_graph(vec![bang_uri.clone()])
            .unwrap();
        let bang_imports: Vec<String> = g_bang
            .nodes
            .iter()
            .find(|n| n.uri == bang_uri)
            .unwrap()
            .imports
            .iter()
            .map(|u| u.to_java_utf8())
            .collect();
        assert_eq!(bang_imports.len(), 2, "{bang_imports:?}");
        assert!(bang_imports.iter().any(|u| u.ends_with("cz.pkl")));
        assert!(bang_imports.iter().any(|u| u.ends_with("c%5E.pkl")));

        // 5. P2: Cross-`/` braces (`{sub/a,top}.pkl`, `{../secret,top}.pkl`) rejected cleanly.
        let bad_brace = canon_cc.join("bad_brace.pkl");
        std::fs::write(&bad_brace, "import* \"{../secret,c0}.pkl\"\n").unwrap();
        assert!(
            host_default
                .analyze_import_graph(vec![crate::path_to_file_uri(&bad_brace)])
                .is_err(),
            "cross-slash braces must be rejected with InvalidGlobPatternException"
        );

        // 6. P2: Opaque globbable reader receives valid `scheme:dummy` (never empty-SSP `scheme:`)
        //    and percent-encodes element names.
        struct OpaqueReader {
            seen_list_uris: Mutex<Vec<String>>,
        }
        impl CustomModuleReader for OpaqueReader {
            fn matches_uri(&self, uri: &PklString) -> bool {
                uri.starts_with("opmod:")
            }
            fn is_hierarchical(&self, _uri: &PklString) -> bool {
                false
            }
            fn is_globbable(&self, _uri: &PklString) -> bool {
                true
            }
            fn resolve_module(
                &self,
                uri: &PklString,
            ) -> Result<(ResolvedModule, ModuleSource), ModuleHostError> {
                let text = if uri == "opmod:root" {
                    "import* \"opmod:item*.pkl\"\n"
                } else {
                    "v = 1\n"
                };
                Ok((
                    ResolvedModule {
                        original_uri: uri.clone(),
                        resolved_uri: uri.clone(),
                        source_uri: uri.clone(),
                    },
                    ModuleSource {
                        text: SourceText::from(text),
                        inferred_name: PklString::default(),
                    },
                ))
            }
            fn list_elements(
                &self,
                base_uri: &PklString,
            ) -> Result<Vec<PathElement>, ModuleHostError> {
                self.seen_list_uris
                    .lock()
                    .unwrap()
                    .push(base_uri.to_java_utf8());
                Ok(vec![
                    PathElement {
                        name: "item one.pkl".into(),
                        is_directory: false,
                    },
                    PathElement {
                        name: "other.txt".into(),
                        is_directory: false,
                    },
                ])
            }
        }
        let reader = Arc::new(OpaqueReader {
            seen_list_uris: Mutex::new(Vec::new()),
        });
        let host_opaque = NativeHost::with_extensions(
            NativeHostConfig {
                allowed_modules: Some(vec!["opmod:".into(), "pkl:".into()]),
                ..Default::default()
            },
            NativeHostExtensions::default().with_custom_module_reader(reader.clone()),
        )
        .unwrap();
        let g_opaque = host_opaque
            .analyze_import_graph(vec!["opmod:root".into()])
            .expect("opaque glob analysis must succeed");
        let root_node = g_opaque
            .nodes
            .iter()
            .find(|n| n.uri == "opmod:root")
            .unwrap();
        assert_eq!(
            root_node.imports,
            vec![PklString::from("opmod:item%20one.pkl")]
        );
        let seen = reader.seen_list_uris.lock().unwrap();
        assert_eq!(seen.as_slice(), &["opmod:item*.pkl".to_string()]);

        // 7. P3: Deep/cyclic hierarchical custom globbable reader under `**` hits
        //    `MAX_ANALYSIS_GLOB_LIST_CALLS` cleanly via iterative worklist without stack overflow.
        struct CyclicGlobReader {
            list_count: std::sync::atomic::AtomicUsize,
        }
        impl CustomModuleReader for CyclicGlobReader {
            fn matches_uri(&self, uri: &PklString) -> bool {
                uri.starts_with("cyc:")
            }
            fn is_hierarchical(&self, _uri: &PklString) -> bool {
                true
            }
            fn is_globbable(&self, _uri: &PklString) -> bool {
                true
            }
            fn resolve_module(
                &self,
                uri: &PklString,
            ) -> Result<(ResolvedModule, ModuleSource), ModuleHostError> {
                let text = if uri == "cyc:/root.pkl" {
                    "import* \"**.pkl\"\n"
                } else {
                    "v = 1\n"
                };
                Ok((
                    ResolvedModule {
                        original_uri: uri.clone(),
                        resolved_uri: uri.clone(),
                        source_uri: uri.clone(),
                    },
                    ModuleSource {
                        text: SourceText::from(text),
                        inferred_name: PklString::default(),
                    },
                ))
            }
            fn list_elements(
                &self,
                _base_uri: &PklString,
            ) -> Result<Vec<PathElement>, ModuleHostError> {
                self.list_count
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(vec![PathElement {
                    name: "sub".into(),
                    is_directory: true,
                }])
            }
        }
        let cyclic_reader = Arc::new(CyclicGlobReader {
            list_count: std::sync::atomic::AtomicUsize::new(0),
        });
        let host_cyclic = NativeHost::with_extensions(
            NativeHostConfig {
                allowed_modules: Some(vec!["cyc:".into(), "pkl:".into()]),
                ..Default::default()
            },
            NativeHostExtensions::default().with_custom_module_reader(cyclic_reader.clone()),
        )
        .unwrap();
        let err_cyclic = host_cyclic
            .analyze_import_graph(vec!["cyc:/root.pkl".into()])
            .expect_err("cyclic globstar must hit complexity cap");
        let err_debug = format!("{err_cyclic:?}");
        assert!(
            err_debug.contains("The glob pattern is too complex."),
            "unexpected cyclic glob error: {err_debug}"
        );
        assert_eq!(
            cyclic_reader
                .list_count
                .load(std::sync::atomic::Ordering::Relaxed),
            MAX_ANALYSIS_GLOB_LIST_CALLS as usize + 1
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
