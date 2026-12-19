// Copyright © 2026 Apple Inc. and the Pkl project authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at http://www.apache.org/licenses/LICENSE-2.0
// Unless required by applicable law or agreed to in writing, software distributed
// under the License is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR
// CONDITIONS OF ANY KIND, either express or implied. See the License for the
// specific language governing permissions and limitations under the License.
//
// Source: pinned Pkl 0.32.0 util/PathResolver.java and EvaluatorSettingsNodes.java.
// Cross-OS path resolution is lexical and never consults the executing Host OS.
use super::*;

impl Vm {
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn resolve_evaluator_settings_path(&mut self) -> Result<(), RuntimeError> {
        let locals = &self
            .frames
            .last()
            .ok_or_else(|| invalid("settings call frame"))?
            .environment
            .locals;
        let start = locals
            .len()
            .checked_sub(3)
            .ok_or_else(|| invalid("settings arguments"))?;
        let args = locals
            .get(start..)
            .ok_or_else(|| invalid("settings arguments"))?;
        let [
            Value::String(base),
            Value::String(path),
            Value::Bool(windows),
        ] = args
        else {
            return Err(invalid("typed settings path arguments"));
        };
        let result = resolve_path(base, path, *windows)?;
        self.stack.push(Value::String(result));
        Ok(())
    }

    /// Pkl 0.33.0 (`HttpNodes.netRcHeaders`, #1817 / #1854): parses `.netrc`
    /// text into `Mapping<String, Mapping<String, Listing<String>>>`.
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn step_net_rc_headers(&mut self) -> Result<(), RuntimeError> {
        let Value::String(text) = self.pop()? else {
            return Err(invalid("netRcHeaders expected String text"));
        };
        let entries = match parse_netrc(&text) {
            Ok(entries) => entries,
            Err(reason) => {
                let mut error =
                    RuntimeError::new(ErrorKind::Type, format!("Cannot parse .netrc: {reason}."));
                error.unavailable_origin = true;
                return Err(error);
            }
        };
        let headers = netrc_to_headers_map(&entries);
        let mapping = self.build_netrc_headers_mapping(headers)?;
        self.stack.push(mapping);
        Ok(())
    }

    fn build_netrc_headers_mapping(
        &mut self,
        headers: Vec<(PklString, PklString)>,
    ) -> Result<Value, RuntimeError> {
        let mapping_class = self.canonical_builtin_class(classes::BuiltinClass::Mapping);
        let mapping_proto = self.heap.get_class(mapping_class)?.prototype;
        let listing_class = self.canonical_builtin_class(classes::BuiltinClass::Listing);
        let listing_proto = self.heap.get_class(listing_class)?.prototype;

        let mut outer = Object {
            parent: Some(mapping_proto),
            collection_kind: crate::heap::CollectionKind::Mapping,
            ..Object::default()
        };
        for (index, (glob_pattern, auth_value)) in headers.into_iter().enumerate() {
            // Listing<String> with single element `auth_value`
            let mut listing = Object {
                parent: Some(listing_proto),
                collection_kind: crate::heap::CollectionKind::Listing,
                length: 1,
                ..Object::default()
            };
            let elem_name = PklString::from("\0netrc:0");
            listing
                .collection_members
                .push(crate::heap::CollectionMember {
                    key: Value::Int(0.into()),
                    name: elem_name.clone(),
                    kind: crate::heap::CollectionMemberKind::Element,
                });
            listing.members.push(Member {
                flags: 0,
                name: elem_name.clone(),
                code: usize::MAX,
                local: false,
                method: false,
                entry: true,
                ty: None,
                type_span: None,
                constant: false,
                fixed: false,
            });
            listing.member_values.insert(
                CacheKey {
                    owner: None,
                    name: elem_name,
                    method: false,
                    entry: true,
                },
                Value::String(auth_value),
            );
            let listing_val = Value::Object(self.heap.allocate(listing));

            // Inner Mapping<String, Listing<String>> with single entry "Authorization"
            let mut inner = Object {
                parent: Some(mapping_proto),
                collection_kind: crate::heap::CollectionKind::Mapping,
                ..Object::default()
            };
            let inner_name = PklString::from("\0netrc:auth");
            inner
                .collection_members
                .push(crate::heap::CollectionMember {
                    key: Value::string("Authorization"),
                    name: inner_name.clone(),
                    kind: crate::heap::CollectionMemberKind::Entry,
                });
            inner.members.push(Member {
                flags: 0,
                name: inner_name.clone(),
                code: usize::MAX,
                local: false,
                method: false,
                entry: true,
                ty: None,
                type_span: None,
                constant: false,
                fixed: false,
            });
            inner.member_values.insert(
                CacheKey {
                    owner: None,
                    name: inner_name,
                    method: false,
                    entry: true,
                },
                listing_val,
            );
            let inner_val = Value::Object(self.heap.allocate(inner));

            // Outer Mapping entry
            let outer_name = PklString::from(format!("\0netrc:{index}"));
            outer
                .collection_members
                .push(crate::heap::CollectionMember {
                    key: Value::String(glob_pattern),
                    name: outer_name.clone(),
                    kind: crate::heap::CollectionMemberKind::Entry,
                });
            outer.members.push(Member {
                flags: 0,
                name: outer_name.clone(),
                code: usize::MAX,
                local: false,
                method: false,
                entry: true,
                ty: None,
                type_span: None,
                constant: false,
                fixed: false,
            });
            outer.member_values.insert(
                CacheKey {
                    owner: None,
                    name: outer_name,
                    method: false,
                    entry: true,
                },
                inner_val,
            );
        }
        Ok(Value::Object(self.heap.allocate(outer)))
    }
}

/// Mirrors `org.pkl.core.util.Netrc`.
struct NetrcEntry {
    machine: Option<Vec<u16>>,
    is_default: bool,
    login: Option<Vec<u16>>,
    password: Option<Vec<u16>>,
}

const NETRC_NULL_LINE: &[u16] = &[
    0x00,
    b'n' as u16,
    b'u' as u16,
    b'l' as u16,
    b'l' as u16,
    b'_' as u16,
    b'l' as u16,
    b'i' as u16,
    b'n' as u16,
    b'e' as u16,
    0x00,
];

fn netrc_is_ws(c: u16) -> bool {
    matches!(c, 0x20 | 0x0a | 0x09 | 0x0d)
}

fn netrc_tokenize(content: &[u16]) -> Result<Vec<Vec<u16>>, &'static str> {
    let mut tokens = Vec::new();
    let len = content.len();
    let mut i = 0;
    let mut at_line_start = true;

    while i < len {
        let c = content[i];
        if c == 0x0a || (c == 0x0d && i + 1 < len && content[i + 1] == 0x0a) {
            if at_line_start {
                tokens.push(NETRC_NULL_LINE.to_vec());
            }
            at_line_start = true;
            if c == 0x0d {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        } else if netrc_is_ws(c) {
            i += 1;
            continue;
        }

        if c == b'#' as u16 && at_line_start {
            // Only a blank line terminates macdef, not a comment.
            at_line_start = false;
            while i < len && content[i] != 0x0a {
                i += 1;
            }
            continue;
        }

        at_line_start = false;
        if c == b'"' as u16 {
            i += 1;
            let mut escape = false;
            let mut buf = Vec::new();
            let mut closed = false;
            while i < len {
                let ch = content[i];
                if escape {
                    let escaped = match ch {
                        0x6e => 0x0a, // 'n' -> '\n'
                        0x74 => 0x09, // 't' -> '\t'
                        0x72 => 0x0d, // 'r' -> '\r'
                        other => other,
                    };
                    buf.push(escaped);
                    escape = false;
                    i += 1;
                    continue;
                }
                match ch {
                    0x22 => {
                        tokens.push(buf);
                        i += 1;
                        closed = true;
                        break;
                    }
                    0x5c => {
                        escape = true;
                    }
                    other => {
                        buf.push(other);
                    }
                }
                i += 1;
            }
            if !closed {
                return Err(if escape {
                    "invalid escape"
                } else {
                    "unclosed quote"
                });
            }
        } else {
            let start = i;
            while i < len && !netrc_is_ws(content[i]) {
                i += 1;
            }
            tokens.push(content[start..i].to_vec());
        }
    }
    Ok(tokens)
}

fn netrc_eq_ascii_ignore_case(token: &[u16], keyword: &[u8]) -> bool {
    token.len() == keyword.len()
        && token
            .iter()
            .zip(keyword)
            .all(|(&u, &k)| u <= 0x7f && (u as u8).to_ascii_lowercase() == k)
}

fn parse_netrc(content: &PklString) -> Result<Vec<NetrcEntry>, &'static str> {
    let units: Vec<u16> = content.encode_utf16().collect();
    let tokens = netrc_tokenize(&units)?;
    let mut entries = Vec::new();

    let mut current_machine: Option<Vec<u16>> = None;
    let mut is_default = false;
    let mut current_login: Option<Vec<u16>> = None;
    let mut current_password: Option<Vec<u16>> = None;

    let mut i = 0;
    while i < tokens.len() {
        let token = &tokens[i];
        i += 1;
        if netrc_eq_ascii_ignore_case(token, b"machine") {
            if current_machine.is_some() {
                entries.push(NetrcEntry {
                    machine: current_machine.take(),
                    is_default,
                    login: current_login.take(),
                    password: current_password.take(),
                });
            }
            is_default = false;
            current_login = None;
            current_password = None;
            if i < tokens.len() {
                current_machine = Some(tokens[i].clone());
                i += 1;
            } else {
                current_machine = None;
            }
        } else if netrc_eq_ascii_ignore_case(token, b"default") {
            if current_machine.is_some() {
                entries.push(NetrcEntry {
                    machine: current_machine.take(),
                    is_default,
                    login: current_login.take(),
                    password: current_password.take(),
                });
            }
            current_login = None;
            current_password = None;
            current_machine = Some("default".encode_utf16().collect());
            is_default = true;
        } else if netrc_eq_ascii_ignore_case(token, b"login") {
            if i < tokens.len() {
                current_login = Some(tokens[i].clone());
                i += 1;
            }
        } else if netrc_eq_ascii_ignore_case(token, b"password") {
            if i < tokens.len() {
                current_password = Some(tokens[i].clone());
                i += 1;
            }
        } else if netrc_eq_ascii_ignore_case(token, b"account") {
            if i < tokens.len() {
                i += 1;
            }
        } else if netrc_eq_ascii_ignore_case(token, b"macdef") {
            while i < tokens.len() {
                if tokens[i].as_slice() == NETRC_NULL_LINE {
                    i += 1;
                    break;
                }
                i += 1;
            }
        }
    }
    if current_machine.is_some() || is_default {
        entries.push(NetrcEntry {
            machine: current_machine,
            is_default,
            login: current_login,
            password: current_password,
        });
    }
    Ok(entries)
}

fn netrc_escape_glob_pattern(units: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(units.len());
    for &c in units {
        if matches!(c, 0x3f | 0x2a | 0x5b | 0x7b | 0x5c) {
            out.push(b'[' as u16);
            out.push(c);
            out.push(b']' as u16);
        } else {
            out.push(c);
        }
    }
    out
}

fn netrc_utf16_to_java_utf8(units: &[u16]) -> Vec<u8> {
    // Java `String.getBytes(StandardCharsets.UTF_8)` replaces lone surrogates with `?`.
    let mut out = Vec::with_capacity(units.len());
    let mut buf = [0u8; 4];
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok(ch) => out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes()),
            Err(_) => out.push(b'?'),
        }
    }
    out
}

fn netrc_to_headers_map(entries: &[NetrcEntry]) -> Vec<(PklString, PklString)> {
    let mut result = Vec::new();
    let mut seen: BTreeSet<Vec<u16>> = BTreeSet::new();
    for entry in entries {
        if entry.login.is_none() && entry.password.is_none() {
            continue;
        }
        if entry.is_default {
            continue;
        }
        let Some(machine) = &entry.machine else {
            continue;
        };
        if machine.contains(&(b'/' as u16)) {
            continue;
        }
        let mut pattern: Vec<u16> = "http{,s}://".encode_utf16().collect();
        pattern.extend_from_slice(&netrc_escape_glob_pattern(machine));
        pattern.extend("/**".encode_utf16());
        if !seen.insert(pattern.clone()) {
            continue;
        }
        let mut creds = Vec::new();
        if let Some(login) = &entry.login {
            creds.extend_from_slice(&netrc_utf16_to_java_utf8(login));
        }
        creds.push(b':');
        if let Some(password) = &entry.password {
            creds.extend_from_slice(&netrc_utf16_to_java_utf8(password));
        }
        let encoded = resources::base64(&creds);
        let auth = PklString::from("Basic ").concat(&encoded);
        result.push((PklString::from_utf16(pattern), auth));
    }
    result
}

fn drive(path: &[u16]) -> bool {
    path.len() >= 2 && matches!(path[0], 65..=90 | 97..=122) && path[1] == 58
}
fn starts(path: &[u16], prefix: &[u16]) -> bool {
    path.starts_with(prefix)
}
fn windows_root(path: &[u16]) -> Vec<u16> {
    if starts(path, &[92, 92]) {
        let Some(first) = path[2..].iter().position(|u| *u == 92).map(|i| i + 2) else {
            return path.to_vec();
        };
        return match path[first + 1..]
            .iter()
            .position(|u| *u == 92)
            .map(|i| i + first + 1)
        {
            Some(second) => path[..=second].to_vec(),
            None => {
                let mut root = path.to_vec();
                root.push(92);
                root
            }
        };
    }
    if drive(path) {
        return path[..if path.get(2) == Some(&92) { 3 } else { 2 }].to_vec();
    }
    if path.first() == Some(&92) {
        return vec![92];
    }
    Vec::new()
}
fn normalize(path: &[u16], windows: bool) -> Result<PklString, RuntimeError> {
    let separator = if windows { 92 } else { 47 };
    let path: Vec<u16> = path
        .iter()
        .map(|unit| if windows && *unit == 47 { 92 } else { *unit })
        .collect();
    let root = if windows {
        windows_root(&path)
    } else {
        vec![47]
    };
    let Some(remainder) = path.get(root.len()..) else {
        // The pinned Java getRoot can append a separator to an incomplete UNC
        // share, after which substring throws an internal exception. Do not
        // fabricate an ordinary normalized value or a JVM exception trace.
        return Err(RuntimeError::new(
            ErrorKind::Unsupported,
            "Incomplete UNC root requires Java internal exception projection.",
        ));
    };
    let mut stack: Vec<&[u16]> = Vec::new();
    for part in remainder.split(|unit| *unit == separator) {
        if part == [46, 46] {
            stack.pop();
        } else if !part.is_empty() && part != [46] {
            stack.push(part);
        }
    }
    let mut result = root;
    for (index, part) in stack.into_iter().enumerate() {
        if index != 0 {
            result.push(separator);
        }
        result.extend_from_slice(part);
    }
    // Java String.split(regex) drops trailing empty components. Preserve that
    // observable rule rather than the source comment's trailing-slash intent.
    Ok(PklString::from_utf16(result))
}
fn resolve_path(
    base: &PklString,
    path: &PklString,
    windows: bool,
) -> Result<PklString, RuntimeError> {
    let (directory, host) = crate::host::resources::evaluator_settings_directory(base)?;
    let path: Vec<u16> = path
        .encode_utf16()
        .map(|u| if windows && u == 47 { 92 } else { u })
        .collect();
    let absolute = if windows {
        drive(&path) || starts(&path, &[92, 92])
    } else {
        path.first() == Some(&47)
    };
    if absolute {
        return normalize(&path, windows);
    }
    let mut base: Vec<u16> = directory.encode_utf16().collect();
    if windows {
        if let Some(host) = host {
            let mut unc = vec![92, 92];
            unc.extend(host.encode_utf16());
            unc.extend(base);
            base = unc;
        } else if base.len() >= 4
            && base[0] == 47
            && matches!(base[1], 65..=90)
            && base[2] == 58
            && base[3] == 47
            && !base[4..]
                .iter()
                .any(|u| matches!(*u, 10 | 13 | 133 | 8232 | 8233))
        {
            base.remove(0);
        }
        for unit in &mut base {
            if *unit == 47 {
                *unit = 92;
            }
        }
    }
    let separator = if windows { 92 } else { 47 };
    let mut joined = if windows && path.first() == Some(&92) {
        windows_root(&base)
    } else {
        base
    };
    if !(windows && path.first() == Some(&92)) && joined.last() != Some(&separator) {
        joined.push(separator);
    }
    joined.extend(path);
    normalize(&joined, windows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn macro_comments_do_not_start_another_machine() {
        let input =
            "macdef init\r\n  # comment\r\nmachine ignored login x\r\n\r\nmachine kept login y\n";
        let entries = parse_netrc(&input.into()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            String::from_utf16(entries[0].machine.as_ref().unwrap()).unwrap(),
            "kept"
        );
    }

    fn check(base: &str, path: &str, windows: bool, expected: &str) {
        assert_eq!(
            resolve_path(&base.into(), &path.into(), windows).unwrap(),
            PklString::from(expected)
        );
    }
    #[test]
    fn posix_directory_resolution_decodes_once_and_clamps_parent_segments() {
        check(
            "file:///path/to/dir/PklProject",
            "../x/./y",
            false,
            "/path/to/x/y",
        );
        check(
            "file:///path/space%20and%2520/PklProject",
            "x",
            false,
            "/path/space and%20/x",
        );
        check("file:/path/to/PklProject", "../../../../", false, "/");
    }
    #[test]
    fn windows_resolution_uses_requested_os_not_the_running_host() {
        check(
            "file:///C:/path/to/dir/PklProject",
            r"..\x\y",
            true,
            r"C:\path\to\x\y",
        );
        check(
            "file:///C:/path/to/dir/PklProject",
            r"\foo\bar",
            true,
            r"C:\foo\bar",
        );
        check("file:///C:/path/PklProject", "D:relative/../x", true, "D:x");
        check("file:///c:/path/PklProject", "x", true, r"\c:\path\x");
    }
    #[test]
    fn unc_host_spelling_and_share_root_are_preserved() {
        check(
            "file://Server/share/dir/PklProject",
            "../x",
            true,
            r"\\Server\share\x",
        );
        check(
            "file:///C:/path/PklProject",
            r"\\server\share\foo\..\bar",
            true,
            r"\\server\share\bar",
        );
    }
    #[test]
    fn trailing_separators_follow_java_split_and_drive_roots_remain() {
        check("file:///path/dir/PklProject", "x/", false, "/path/dir/x");
        check("file:///C:/path/PklProject", "C:/", true, "C:\\");
    }
    #[test]
    fn path_values_preserve_non_scalar_utf16_units() {
        let value = PklString::from_utf16(vec![120, 0xd800, 47, 121]);
        assert_eq!(
            resolve_path(&"file:///tmp/PklProject".into(), &value, false)
                .unwrap()
                .encode_utf16()
                .collect::<Vec<_>>(),
            vec![47, 116, 109, 112, 47, 120, 0xd800, 47, 121]
        );
    }
}
