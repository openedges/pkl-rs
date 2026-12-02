//! Backing runtime implementation for Pkl 0.33.0's `pkl:net` module (#1834)
//! and `String.isValidUrl`.
//!
//! Mirrors `org.pkl.core.util.url.{PercentEncoder,UrlParser,UrlFactory}`,
//! `org.pkl.core.stdlib.net.{NetNodes,UrlNodes}`, and `GetParsedUrlNode`.

use super::*;
use crate::heap::{CollectionKind, CollectionMember, CollectionMemberKind};
use crate::vm::modules::CachedModule;
use std::collections::BTreeMap;

/// Parsed RFC 3986 (+ RFC 6874 IPv6 zone identifier) URL components, each in
/// percent-encoded form (`UrlParser.Parsed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedUrl {
    pub(crate) scheme: Option<PklString>,
    pub(crate) user_info: Option<PklString>,
    pub(crate) host: Option<PklString>,
    pub(crate) port: Option<PklString>,
    pub(crate) path: PklString,
    pub(crate) query: Option<PklString>,
    pub(crate) fragment: Option<PklString>,
}

impl ParsedUrl {
    pub(crate) fn serialize(&self) -> PklString {
        let mut out = crate::pkl_string::PklStringBuilder::default();
        if let Some(scheme) = &self.scheme {
            out.push_value(scheme);
            out.push_str(":");
        }
        if let Some(host) = &self.host {
            out.push_str("//");
            serialize_authority_into(&mut out, self.user_info.as_ref(), host, self.port.as_ref());
        }
        out.push_value(&self.path);
        if let Some(query) = &self.query {
            out.push_str("?");
            out.push_value(query);
        }
        if let Some(fragment) = &self.fragment {
            out.push_str("#");
            out.push_value(fragment);
        }
        out.finish()
    }

    pub(crate) fn authority(&self) -> Option<PklString> {
        self.host
            .as_ref()
            .map(|host| serialize_authority(self.user_info.as_ref(), host, self.port.as_ref()))
    }
}

fn serialize_authority_into(
    out: &mut crate::pkl_string::PklStringBuilder,
    user_info: Option<&PklString>,
    host: &PklString,
    port: Option<&PklString>,
) {
    if let Some(ui) = user_info {
        out.push_value(ui);
        out.push_str("@");
    }
    out.push_value(host);
    if let Some(p) = port {
        out.push_str(":");
        out.push_value(p);
    }
}

fn serialize_authority(
    user_info: Option<&PklString>,
    host: &PklString,
    port: Option<&PklString>,
) -> PklString {
    let mut out = crate::pkl_string::PklStringBuilder::default();
    serialize_authority_into(&mut out, user_info, host, port);
    out.finish()
}

// ==================== Character classes & PercentEncoder ====================

#[inline]
fn is_alpha(c: u32) -> bool {
    (0x61..=0x7A).contains(&c) || (0x41..=0x5A).contains(&c)
}

#[inline]
fn is_digit(c: u32) -> bool {
    (0x30..=0x39).contains(&c)
}

#[inline]
fn is_hex_digit(c: u32) -> bool {
    is_digit(c) || (0x61..=0x66).contains(&c) || (0x41..=0x46).contains(&c)
}

#[inline]
fn hex_value(c: u32) -> u8 {
    match c {
        0x30..=0x39 => (c - 0x30) as u8,
        0x61..=0x66 => (c - 0x61 + 10) as u8,
        0x41..=0x46 => (c - 0x41 + 10) as u8,
        _ => 0,
    }
}

#[inline]
fn upper_hex_char(v: u8) -> u8 {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    HEX[(v & 0xF) as usize]
}

#[inline]
fn is_unreserved(c: u32) -> bool {
    is_alpha(c) || is_digit(c) || matches!(c, 0x2D | 0x2E | 0x5F | 0x7E) // - . _ ~
}

#[inline]
fn is_sub_delim(c: u32) -> bool {
    matches!(
        c,
        0x21 | 0x24 | 0x26 | 0x27 | 0x28 | 0x29 | 0x2A | 0x2B | 0x2C | 0x3B | 0x3D
    ) // ! $ & ' ( ) * + , ; =
}

#[inline]
fn is_pchar(c: u32) -> bool {
    is_unreserved(c) || is_sub_delim(c) || c == 0x3A || c == 0x40 // : @
}

#[inline]
fn is_userinfo_char(c: u32) -> bool {
    is_unreserved(c) || is_sub_delim(c) || c == 0x3A // :
}

#[inline]
fn is_reg_name_char(c: u32) -> bool {
    is_unreserved(c) || is_sub_delim(c)
}

#[inline]
fn is_path_char(c: u32) -> bool {
    is_pchar(c) || c == 0x2F // /
}

#[inline]
fn is_query_or_fragment_char(c: u32) -> bool {
    is_pchar(c) || c == 0x2F || c == 0x3F // / ?
}

#[inline]
fn is_scheme_char(c: u32) -> bool {
    is_alpha(c) || is_digit(c) || matches!(c, 0x2B | 0x2D | 0x2E) // + - .
}

#[inline]
fn is_authority_terminator(c: u16) -> bool {
    matches!(c, 0x2F | 0x3F | 0x23) // / ? #
}

/// Iterates UTF-16 units yielding Java-equivalent Unicode code points (pairing
/// valid surrogate pairs and preserving lone surrogates as raw `0xD800..=0xDFFF`).
struct Utf16CodePoints<'a> {
    units: &'a [u16],
    pos: usize,
}

impl<'a> Utf16CodePoints<'a> {
    fn new(units: &'a [u16]) -> Self {
        Self { units, pos: 0 }
    }
}

impl Iterator for Utf16CodePoints<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        let first = *self.units.get(self.pos)?;
        self.pos += 1;
        if (0xD800..=0xDBFF).contains(&first)
            && let Some(&second) = self.units.get(self.pos)
            && (0xDC00..=0xDFFF).contains(&second)
        {
            self.pos += 1;
            let cp = 0x10000 + (((u32::from(first) - 0xD800) << 10) | (u32::from(second) - 0xDC00));
            return Some(cp);
        }
        Some(u32::from(first))
    }
}

fn push_pct_byte(out: &mut String, b: u8) {
    out.push('%');
    out.push(upper_hex_char(b >> 4) as char);
    out.push(upper_hex_char(b & 0xF) as char);
}

fn encode_utf8_code_point(cp: u32, out: &mut String) {
    if let Some(ch) = char::from_u32(cp) {
        let mut buf = [0u8; 4];
        for &b in ch.encode_utf8(&mut buf).as_bytes() {
            push_pct_byte(out, b);
        }
    } else {
        // Java `new String(Character.toChars(loneSurrogate)).getBytes(UTF_8)` -> `'?'` (0x3F).
        push_pct_byte(out, b'?');
    }
}

fn is_encoded_units(units: &[u16], allowed: fn(u32) -> bool) -> bool {
    Utf16CodePoints::new(units).all(|cp| cp == 0x25 || allowed(cp))
}

fn encode_units(units: &[u16], allowed: fn(u32) -> bool) -> PklString {
    if is_encoded_units(units, allowed) {
        return units_to_pkl_string(units);
    }
    let mut out = String::with_capacity(units.len());
    for cp in Utf16CodePoints::new(units) {
        if cp == 0x25 || allowed(cp) {
            out.push(char::from_u32(cp).expect("allowed/percent is ASCII"));
        } else {
            encode_utf8_code_point(cp, &mut out);
        }
    }
    PklString::from(out)
}

fn encode_optional(units: Option<&[u16]>, allowed: fn(u32) -> bool) -> Option<PklString> {
    units.map(|u| encode_units(u, allowed))
}

/// `PercentEncoder.encodeComponent`: percent-encodes everything not in RFC 3986
/// `unreserved` (`%` included).
pub(crate) fn encode_url_component(value: &PklString) -> PklString {
    if let Some(s) = value.as_str() {
        let mut out = String::with_capacity(s.len());
        for ch in s.chars() {
            let cp = ch as u32;
            if is_unreserved(cp) {
                out.push(ch);
            } else {
                encode_utf8_code_point(cp, &mut out);
            }
        }
        return PklString::from(out);
    }
    let units: Vec<u16> = value.encode_utf16().collect();
    let mut out = String::with_capacity(units.len());
    for cp in Utf16CodePoints::new(&units) {
        if is_unreserved(cp) {
            out.push(char::from_u32(cp).expect("unreserved is ASCII"));
        } else {
            encode_utf8_code_point(cp, &mut out);
        }
    }
    PklString::from(out)
}

/// `PercentEncoder.encodeForm` (`java.net.URLEncoder.encode(value, UTF_8)`).
/// Keeps `A-Z`, `a-z`, `0-9`, `.`, `-`, `*`, `_` literally; maps `' '` to `'+'`;
/// percent-encodes everything else as UTF-8 bytes with uppercase hex.
fn encode_form_into(out: &mut String, value: &PklString) {
    let push_cp = |cp: u32, out: &mut String| {
        if is_alpha(cp) || is_digit(cp) || matches!(cp, 0x2E | 0x2D | 0x2A | 0x5F) {
            out.push(char::from_u32(cp).expect("ASCII"));
        } else if cp == 0x20 {
            out.push('+');
        } else {
            encode_utf8_code_point(cp, out);
        }
    };
    if let Some(s) = value.as_str() {
        for ch in s.chars() {
            push_cp(ch as u32, out);
        }
    } else {
        let units: Vec<u16> = value.encode_utf16().collect();
        for cp in Utf16CodePoints::new(&units) {
            push_cp(cp, out);
        }
    }
}

fn pkl_string_to_java_utf8_bytes(value: &PklString) -> Vec<u8> {
    if let Some(s) = value.as_str() {
        return s.as_bytes().to_vec();
    }
    let units: Vec<u16> = value.encode_utf16().collect();
    let mut bytes = Vec::with_capacity(units.len());
    for cp in Utf16CodePoints::new(&units) {
        if let Some(ch) = char::from_u32(cp) {
            let mut buf = [0u8; 4];
            bytes.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
        } else {
            bytes.push(b'?');
        }
    }
    bytes
}

/// `PercentEncoder.decode` (when `plus_as_space == false`) or `decodeForm`
/// (when `plus_as_space == true`).
pub(crate) fn decode_percent_units(units: &[u16], plus_as_space: bool) -> PklString {
    if !units.contains(&0x25) && (!plus_as_space || !units.contains(&0x2B)) {
        return units_to_pkl_string(units);
    }
    let input = units_to_pkl_string(units);
    decode_percent(&input, plus_as_space)
}

pub(crate) fn decode_percent(input: &PklString, plus_as_space: bool) -> PklString {
    if let Some(s) = input.as_str()
        && !s.as_bytes().contains(&b'%')
        && (!plus_as_space || !s.as_bytes().contains(&b'+'))
    {
        return input.clone();
    }
    let raw = pkl_string_to_java_utf8_bytes(input);
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let b = raw[i];
        if plus_as_space && b == b'+' {
            out.push(b' ');
            i += 1;
        } else if b == b'%'
            && i + 2 < raw.len()
            && is_hex_digit(u32::from(raw[i + 1]))
            && is_hex_digit(u32::from(raw[i + 2]))
        {
            let octet = (hex_value(u32::from(raw[i + 1])) << 4) | hex_value(u32::from(raw[i + 2]));
            out.push(octet);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    crate::resources::decode_utf8(&out)
}

fn normalize_percent(value: &PklString) -> PklString {
    let units: Vec<u16> = value.encode_utf16().collect();
    if !units.contains(&0x25) {
        return value.clone();
    }
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        if units[i] == 0x25
            && i + 2 < units.len()
            && is_hex_digit(u32::from(units[i + 1]))
            && is_hex_digit(u32::from(units[i + 2]))
        {
            let octet =
                (hex_value(u32::from(units[i + 1])) << 4) | hex_value(u32::from(units[i + 2]));
            if is_unreserved(u32::from(octet)) {
                out.push(u16::from(octet));
            } else {
                out.push(0x25);
                out.push(u16::from(upper_hex_char(octet >> 4)));
                out.push(u16::from(upper_hex_char(octet & 0xF)));
            }
            i += 3;
        } else {
            out.push(units[i]);
            i += 1;
        }
    }
    units_to_pkl_string(&out)
}

fn units_to_pkl_string(units: &[u16]) -> PklString {
    if units.iter().all(|&u| u < 0x80) {
        let bytes: Vec<u8> = units.iter().map(|&u| u as u8).collect();
        // SAFETY-free safe conversion: all bytes are < 0x80 (valid ASCII/UTF-8).
        return PklString::from(String::from_utf8(bytes).expect("ASCII is valid UTF-8"));
    }
    PklString::from_utf16(units.to_vec())
}

// ==================== UrlParser ====================

fn index_of(units: &[u16], needle: u16, from: usize) -> Option<usize> {
    if from >= units.len() {
        return None;
    }
    units[from..]
        .iter()
        .position(|&c| c == needle)
        .map(|pos| from + pos)
}

fn last_index_of(units: &[u16], needle: u16) -> Option<usize> {
    units.iter().rposition(|&c| c == needle)
}

fn index_of_slice(units: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(units.len()));
    }
    if from >= units.len() || units.len() - from < needle.len() {
        return None;
    }
    units[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|pos| from + pos)
}

fn starts_with_at(units: &[u16], prefix: &[u16], offset: usize) -> bool {
    units
        .get(offset..)
        .is_some_and(|rest| rest.starts_with(prefix))
}

pub(crate) fn percent_encoding_failure_units(units: &[u16]) -> Option<PklString> {
    let mut i = index_of(units, 0x25, 0)?;
    loop {
        if i + 2 >= units.len()
            || !is_hex_digit(u32::from(units[i + 1]))
            || !is_hex_digit(u32::from(units[i + 2]))
        {
            let octet = units_to_pkl_string(&units[i..(i + 3).min(units.len())]);
            return Some(
                PklString::from("`")
                    .concat(&octet)
                    .concat(&"` is not a percent-encoded octet.".into()),
            );
        }
        i = index_of(units, 0x25, i + 3)?;
    }
}

pub(crate) fn percent_encoding_failure(input: &PklString) -> Option<PklString> {
    let units: Vec<u16> = input.encode_utf16().collect();
    percent_encoding_failure_units(&units)
}

fn is_ip_literal(host: &[u16]) -> bool {
    host.first() == Some(&0x5B) && host.last() == Some(&0x5D) // [ ... ]
}

fn port_separator(host_and_port: &[u16]) -> Option<usize> {
    if host_and_port.first() == Some(&0x5B) {
        let close = index_of(host_and_port, 0x5D, 0)?;
        let next = close + 1;
        return (next < host_and_port.len() && host_and_port[next] == 0x3A).then_some(next);
    }
    last_index_of(host_and_port, 0x3A)
}

fn is_port(port: &[u16]) -> bool {
    port.iter().all(|&c| is_digit(u32::from(c)))
}

fn is_dec_octet(input: &[u16]) -> bool {
    let len = input.len();
    if len == 0 || len > 3 || (len > 1 && input[0] == 0x30) {
        return false;
    }
    let mut value = 0u32;
    for &c in input {
        if !is_digit(u32::from(c)) {
            return false;
        }
        value = value * 10 + u32::from(c - 0x30);
    }
    value <= 255
}

fn is_ipv4_address(input: &[u16]) -> bool {
    let mut octets = 0usize;
    let mut start = 0usize;
    loop {
        let dot = index_of(input, 0x2E, start);
        let end = dot.unwrap_or(input.len());
        if !is_dec_octet(&input[start..end]) {
            return false;
        }
        octets += 1;
        match dot {
            None => return octets == 4,
            Some(pos) => start = pos + 1,
        }
    }
}

fn is_h16(input: &[u16]) -> bool {
    let len = input.len();
    (1..=4).contains(&len) && input.iter().all(|&c| is_hex_digit(u32::from(c)))
}

fn count_ipv6_pieces(input: &[u16]) -> Option<usize> {
    let mut pieces = 0usize;
    let mut start = 0usize;
    loop {
        match index_of(input, 0x3A, start) {
            None => {
                if index_of(input, 0x2E, start).is_some() {
                    return is_ipv4_address(&input[start..]).then_some(pieces + 2);
                }
                return is_h16(&input[start..]).then_some(pieces + 1);
            }
            Some(colon) => {
                if !is_h16(&input[start..colon]) {
                    return None;
                }
                pieces += 1;
                start = colon + 1;
            }
        }
    }
}

fn is_ipv6_address(address: &[u16]) -> bool {
    const DOUBLE_COLON: &[u16] = &[0x3A, 0x3A];
    let Some(elision) = index_of_slice(address, DOUBLE_COLON, 0) else {
        return count_ipv6_pieces(address) == Some(8);
    };
    if index_of_slice(address, DOUBLE_COLON, elision + 1).is_some() {
        return false;
    }
    let head = &address[..elision];
    let tail = &address[elision + 2..];
    let head_pieces = if head.is_empty() {
        Some(0)
    } else if head.contains(&0x2E) {
        None
    } else {
        count_ipv6_pieces(head)
    };
    let tail_pieces = if tail.is_empty() {
        Some(0)
    } else {
        count_ipv6_pieces(tail)
    };
    matches!((head_pieces, tail_pieces), (Some(h), Some(t)) if h + t <= 7)
}

fn is_zone_id(zone_id: &[u16]) -> bool {
    if zone_id.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < zone_id.len() {
        let c = zone_id[i];
        if c == 0x25 {
            if i + 2 >= zone_id.len()
                || !is_hex_digit(u32::from(zone_id[i + 1]))
                || !is_hex_digit(u32::from(zone_id[i + 2]))
            {
                return false;
            }
            i += 3;
        } else if !is_unreserved(u32::from(c)) {
            return false;
        } else {
            i += 1;
        }
    }
    true
}

fn is_ipv_future(address: &[u16]) -> bool {
    let Some(dot) = index_of(address, 0x2E, 0) else {
        return false;
    };
    if dot < 2 || dot == address.len() - 1 {
        return false;
    }
    if !address[1..dot].iter().all(|&c| is_hex_digit(u32::from(c))) {
        return false;
    }
    address[dot + 1..]
        .iter()
        .all(|&c| is_userinfo_char(u32::from(c)))
}

fn host_failure(host: &[u16]) -> Option<PklString> {
    const PCT_25: &[u16] = &[0x25, 0x32, 0x35];
    if is_ip_literal(host) {
        if host.len() < 3 {
            return Some(
                PklString::from("The IP literal `")
                    .concat(&units_to_pkl_string(host))
                    .concat(&"` is empty.".into()),
            );
        }
        let address = &host[1..host.len() - 1];
        if matches!(address[0], 0x76 | 0x56) {
            return if is_ipv_future(address) {
                None
            } else {
                Some(
                    PklString::from("`")
                        .concat(&units_to_pkl_string(address))
                        .concat(&"` is not an IPvFuture address.".into()),
                )
            };
        }
        let Some(zone) = index_of_slice(address, PCT_25, 0) else {
            if is_ipv6_address(address) {
                return None;
            }
            return Some(if !address.contains(&0x25) {
                PklString::from("`")
                    .concat(&units_to_pkl_string(address))
                    .concat(&"` is not an IPv6 address.".into())
            } else {
                "A zone identifier must be preceded by `%25`, as in `[fe80::1%25eth0]`.".into()
            });
        };
        if zone == 0 {
            return Some(
                PklString::from("The IP literal `")
                    .concat(&units_to_pkl_string(host))
                    .concat(&"` states a zone identifier but no address.".into()),
            );
        }
        let address6 = &address[..zone];
        if !is_ipv6_address(address6) {
            return Some(
                PklString::from("`")
                    .concat(&units_to_pkl_string(address6))
                    .concat(&"` is not an IPv6 address.".into()),
            );
        }
        let zone_id = &address[zone + 3..];
        if zone_id.is_empty() {
            return Some(
                PklString::from("The zone identifier of `")
                    .concat(&units_to_pkl_string(host))
                    .concat(&"` is empty.".into()),
            );
        }
        return if is_zone_id(zone_id) {
            None
        } else {
            Some(
                PklString::from("The zone identifier `")
                    .concat(&units_to_pkl_string(zone_id))
                    .concat(
                        &"` may only hold unreserved characters and percent-encoded octets.".into(),
                    ),
            )
        };
    }
    if host.first() == Some(&0x5B) {
        return Some(if !host.contains(&0x5D) {
            PklString::from("The IP literal `")
                .concat(&units_to_pkl_string(host))
                .concat(&"` is missing a closing `]`.".into())
        } else {
            PklString::from("The IP literal `")
                .concat(&units_to_pkl_string(host))
                .concat(&"` has trailing characters after its `]`.".into())
        });
    }
    if host.contains(&0x5B) || host.contains(&0x5D) {
        return Some(
            "A registered name cannot contain `[` or `]`; percent-encode them, or enclose an IP address in brackets."
                .into(),
        );
    }
    if host.contains(&0x3A) {
        return Some(
            "A registered name cannot contain `:`; percent-encode it, or enclose an IPv6 address in brackets."
                .into(),
        );
    }
    percent_encoding_failure_units(host)
}

fn starts_with_colon_segment(path: &[u16]) -> bool {
    let Some(colon) = index_of(path, 0x3A, 0) else {
        return false;
    };
    let slash = index_of(path, 0x2F, 0);
    slash.is_none_or(|s| colon < s)
}

fn path_failure(path: &[u16], has_scheme: bool, has_authority: bool) -> Option<PklString> {
    if let Some(err) = percent_encoding_failure_units(path) {
        return Some(err);
    }
    if has_authority {
        return if path.is_empty() || path[0] == 0x2F {
            None
        } else {
            Some("A path that follows an authority must start with `/`.".into())
        };
    }
    if starts_with_at(path, &[0x2F, 0x2F], 0) {
        return Some("A path that follows no authority cannot start with `//`.".into());
    }
    if !has_scheme && starts_with_colon_segment(path) {
        return Some(
            "The first segment of a relative path cannot contain `:`; precede it with `./`, as in `./a:b`."
                .into(),
        );
    }
    None
}

fn parse_as_written(input: &PklString, encode: bool) -> Result<ParsedUrl, PklString> {
    let units: Vec<u16> = input.encode_utf16().collect();
    let length = units.len();

    // scheme = ALPHA *( ALPHA / DIGIT / "+" / "-" / "." ) ":"
    let mut scheme: Option<&[u16]> = None;
    let mut pointer = 0usize;
    if length > 0 && is_alpha(u32::from(units[0])) {
        let mut end = 1;
        while end < length && is_scheme_char(u32::from(units[end])) {
            end += 1;
        }
        if end < length && units[end] == 0x3A {
            scheme = Some(&units[..end]);
            pointer = end + 1;
        }
    }

    // authority = [ userinfo "@" ] host [ ":" port ]
    let mut user_info: Option<&[u16]> = None;
    let mut host: Option<&[u16]> = None;
    let mut port: Option<&[u16]> = None;
    if starts_with_at(&units, &[0x2F, 0x2F], pointer) {
        pointer += 2;
        let mut end = pointer;
        while end < length && !is_authority_terminator(units[end]) {
            end += 1;
        }
        let authority = &units[pointer..end];
        pointer = end;

        let host_slice = if let Some(at) = last_index_of(authority, 0x40) {
            let ui = &authority[..at];
            if let Some(hint) = percent_encoding_failure_units(ui) {
                return Err(hint);
            }
            user_info = Some(ui);
            &authority[at + 1..]
        } else {
            authority
        };

        let host_only = if let Some(colon) = port_separator(host_slice) {
            let port_slice = &host_slice[colon + 1..];
            if !is_port(port_slice) {
                return Err(PklString::from("The port `")
                    .concat(&units_to_pkl_string(port_slice))
                    .concat(&"` can only hold digits.".into()));
            }
            port = Some(port_slice);
            &host_slice[..colon]
        } else {
            host_slice
        };

        if let Some(hint) = host_failure(host_only) {
            return Err(hint);
        }
        host = Some(host_only);
    }

    let mut path_end = pointer;
    while path_end < length && units[path_end] != 0x3F && units[path_end] != 0x23 {
        path_end += 1;
    }
    let path_slice = &units[pointer..path_end];
    if let Some(hint) = path_failure(path_slice, scheme.is_some(), host.is_some()) {
        return Err(hint);
    }
    pointer = path_end;

    let mut query: Option<&[u16]> = None;
    if pointer < length && units[pointer] == 0x3F {
        let end = index_of(&units, 0x23, pointer + 1).unwrap_or(length);
        let q = &units[pointer + 1..end];
        if let Some(hint) = percent_encoding_failure_units(q) {
            return Err(hint);
        }
        query = Some(q);
        pointer = end;
    }

    let mut fragment: Option<&[u16]> = None;
    if pointer < length && units[pointer] == 0x23 {
        let f = &units[pointer + 1..];
        if let Some(hint) = percent_encoding_failure_units(f) {
            return Err(hint);
        }
        fragment = Some(f);
    }

    if encode {
        Ok(ParsedUrl {
            scheme: scheme.map(units_to_pkl_string),
            user_info: encode_optional(user_info, is_userinfo_char),
            host: host.map(|h| {
                if is_ip_literal(h) {
                    units_to_pkl_string(h)
                } else {
                    encode_units(h, is_reg_name_char)
                }
            }),
            port: port.map(units_to_pkl_string),
            path: encode_units(path_slice, is_path_char),
            query: encode_optional(query, is_query_or_fragment_char),
            fragment: encode_optional(fragment, is_query_or_fragment_char),
        })
    } else {
        Ok(ParsedUrl {
            scheme: scheme.map(units_to_pkl_string),
            user_info: user_info.map(units_to_pkl_string),
            host: host.map(units_to_pkl_string),
            port: port.map(units_to_pkl_string),
            path: units_to_pkl_string(path_slice),
            query: query.map(units_to_pkl_string),
            fragment: fragment.map(units_to_pkl_string),
        })
    }
}

pub(crate) fn parse_url(input: &PklString) -> Result<ParsedUrl, PklString> {
    parse_as_written(input, true)
}

fn is_encoded_component(input: &PklString, allowed: fn(u32) -> bool) -> bool {
    let units: Vec<u16> = input.encode_utf16().collect();
    is_encoded_units(&units, allowed) && percent_encoding_failure_units(&units).is_none()
}

pub(crate) fn is_valid_scheme(input: &PklString) -> bool {
    let units: Vec<u16> = input.encode_utf16().collect();
    !units.is_empty()
        && is_alpha(u32::from(units[0]))
        && units[1..].iter().all(|&c| is_scheme_char(u32::from(c)))
}

pub(crate) fn is_valid_user_info(input: &PklString) -> bool {
    is_encoded_component(input, is_userinfo_char)
}

pub(crate) fn is_valid_host(input: &PklString) -> bool {
    let units: Vec<u16> = input.encode_utf16().collect();
    host_failure(&units).is_none()
        && (is_ip_literal(&units) || is_encoded_units(&units, is_reg_name_char))
}

pub(crate) fn is_valid_path(input: &PklString, has_scheme: bool, has_authority: bool) -> bool {
    let units: Vec<u16> = input.encode_utf16().collect();
    path_failure(&units, has_scheme, has_authority).is_none()
        && is_encoded_units(&units, is_path_char)
}

pub(crate) fn is_valid_query_or_fragment(input: &PklString) -> bool {
    is_encoded_component(input, is_query_or_fragment_char)
}

/// Strict RFC 3986 absolute URL validation backing `String.isValidUrl` and `Uri`.
#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(crate) fn is_valid_url(input: &PklString) -> bool {
    let Ok(parsed) = parse_as_written(input, false) else {
        return false;
    };
    parsed.scheme.is_some()
        && parsed.user_info.as_ref().is_none_or(is_valid_user_info)
        && parsed.host.as_ref().is_none_or(is_valid_host)
        && is_valid_path(&parsed.path, true, parsed.host.is_some())
        && parsed.query.as_ref().is_none_or(is_valid_query_or_fragment)
        && parsed
            .fragment
            .as_ref()
            .is_none_or(is_valid_query_or_fragment)
}

pub(crate) fn host_kind(host: &PklString) -> &'static str {
    let units: Vec<u16> = host.encode_utf16().collect();
    if is_ip_literal(&units) {
        return if matches!(units.get(1), Some(0x76 | 0x56)) {
            "ipvFuture"
        } else {
            "ipv6"
        };
    }
    if is_ipv4_address(&units) {
        "ipv4"
    } else {
        "name"
    }
}

pub(crate) fn zone_id(host: &PklString) -> Option<PklString> {
    const PCT_25: &[u16] = &[0x25, 0x32, 0x35];
    let units: Vec<u16> = host.encode_utf16().collect();
    if !is_ip_literal(&units) {
        return None;
    }
    let zone = index_of_slice(&units, PCT_25, 0)?;
    Some(decode_percent_units(
        &units[zone + 3..units.len() - 1],
        false,
    ))
}

pub(crate) fn segments(path: &PklString) -> Vec<PklString> {
    let units: Vec<u16> = path.encode_utf16().collect();
    if units.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = if units[0] == 0x2F { 1 } else { 0 };
    loop {
        match index_of(&units, 0x2F, start) {
            None => {
                out.push(decode_percent_units(&units[start..], false));
                return out;
            }
            Some(slash) => {
                out.push(decode_percent_units(&units[start..slash], false));
                start = slash + 1;
            }
        }
    }
}

pub(crate) fn query_parameters(query: &PklString) -> Vec<(PklString, Vec<PklString>)> {
    let units: Vec<u16> = query.encode_utf16().collect();
    if units.is_empty() {
        return Vec::new();
    }
    let mut order: Vec<PklString> = Vec::new();
    let mut map: BTreeMap<PklString, usize> = BTreeMap::new();
    let mut values: Vec<Vec<PklString>> = Vec::new();
    let mut start = 0usize;
    while start < units.len() {
        let end = index_of(&units, 0x26, start).unwrap_or(units.len()); // &
        let sep = index_of(&units, 0x3D, start); // =
        if end > start
            && let Some(sep) = sep
            && sep < end
        {
            let name = decode_percent_units(&units[start..sep], true);
            let value = decode_percent_units(&units[sep + 1..end], true);
            if let Some(&slot) = map.get(&name) {
                values[slot].push(value);
            } else {
                let slot = order.len();
                map.insert(name.clone(), slot);
                order.push(name);
                values.push(vec![value]);
            }
        }
        start = end + 1;
    }
    order.into_iter().zip(values).collect()
}

// ==================== Resolution & Normalization ====================

fn remove_last_segment(out: &mut Vec<u16>) {
    if let Some(last_slash) = last_index_of(out, 0x2F) {
        out.truncate(last_slash);
    } else {
        out.clear();
    }
}

fn remove_dot_segments_units(path: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(path.len());
    let len = path.len();
    let mut p = 0usize;
    while p < len {
        if starts_with_at(path, &[0x2E, 0x2E, 0x2F], p) {
            // ../
            p += 3;
        } else if starts_with_at(path, &[0x2E, 0x2F], p) {
            // ./
            p += 2;
        } else if starts_with_at(path, &[0x2F, 0x2E, 0x2F], p) {
            // /./
            p += 2;
        } else if p + 2 == len && starts_with_at(path, &[0x2F, 0x2E], p) {
            // /.
            out.push(0x2F);
            p = len;
        } else if starts_with_at(path, &[0x2F, 0x2E, 0x2E, 0x2F], p) {
            // /../
            remove_last_segment(&mut out);
            p += 3;
        } else if p + 3 == len && starts_with_at(path, &[0x2F, 0x2E, 0x2E], p) {
            // /..
            remove_last_segment(&mut out);
            out.push(0x2F);
            p = len;
        } else if p + 1 == len && path[p] == 0x2E {
            // .
            p = len;
        } else if p + 2 == len && starts_with_at(path, &[0x2E, 0x2E], p) {
            // ..
            p = len;
        } else {
            let search_from = if path[p] == 0x2F { p + 1 } else { p };
            let end = index_of(path, 0x2F, search_from).unwrap_or(len);
            out.extend_from_slice(&path[p..end]);
            p = end;
        }
    }
    out
}

fn remove_dot_segments(path: &PklString, has_authority: bool) -> PklString {
    let units: Vec<u16> = path.encode_utf16().collect();
    let result = remove_dot_segments_units(&units);
    if !has_authority && starts_with_at(&result, &[0x2F, 0x2F], 0) {
        let mut prefixed = Vec::with_capacity(result.len() + 2);
        prefixed.extend_from_slice(&[0x2F, 0x2E]); // /.
        prefixed.extend_from_slice(&result);
        units_to_pkl_string(&prefixed)
    } else {
        units_to_pkl_string(&result)
    }
}

fn merge_paths(base: &ParsedUrl, ref_path: &PklString) -> PklString {
    if base.host.is_some() && base.path.is_empty() {
        return PklString::from("/").concat(ref_path);
    }
    let base_units: Vec<u16> = base.path.encode_utf16().collect();
    match last_index_of(&base_units, 0x2F) {
        None => ref_path.clone(),
        Some(last_slash) => units_to_pkl_string(&base_units[..=last_slash]).concat(ref_path),
    }
}

pub(crate) fn resolve_url(base: &ParsedUrl, reference: &ParsedUrl) -> ParsedUrl {
    if reference.scheme.is_some() {
        return ParsedUrl {
            scheme: reference.scheme.clone(),
            user_info: reference.user_info.clone(),
            host: reference.host.clone(),
            port: reference.port.clone(),
            path: remove_dot_segments(&reference.path, reference.host.is_some()),
            query: reference.query.clone(),
            fragment: reference.fragment.clone(),
        };
    }
    if reference.host.is_some() {
        return ParsedUrl {
            scheme: base.scheme.clone(),
            user_info: reference.user_info.clone(),
            host: reference.host.clone(),
            port: reference.port.clone(),
            path: remove_dot_segments(&reference.path, true),
            query: reference.query.clone(),
            fragment: reference.fragment.clone(),
        };
    }
    let (path, query) = if reference.path.is_empty() {
        (
            base.path.clone(),
            reference.query.clone().or_else(|| base.query.clone()),
        )
    } else {
        let merged = if reference.path.starts_with("/") {
            reference.path.clone()
        } else {
            merge_paths(base, &reference.path)
        };
        (
            remove_dot_segments(&merged, base.host.is_some()),
            reference.query.clone(),
        )
    };
    ParsedUrl {
        scheme: base.scheme.clone(),
        user_info: base.user_info.clone(),
        host: base.host.clone(),
        port: base.port.clone(),
        path,
        query,
        fragment: reference.fragment.clone(),
    }
}

fn to_lower_ascii_units(units: &[u16]) -> PklString {
    let lowered: Vec<u16> = units
        .iter()
        .map(|&c| {
            if (0x41..=0x5A).contains(&c) {
                c + 0x20
            } else {
                c
            }
        })
        .collect();
    units_to_pkl_string(&lowered)
}

fn to_lower_ascii_outside_octets(value: &PklString) -> PklString {
    let units: Vec<u16> = value.encode_utf16().collect();
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let c = units[i];
        if c == 0x25 && i + 2 < units.len() {
            out.extend_from_slice(&units[i..i + 3]);
            i += 3;
        } else {
            out.push(if (0x41..=0x5A).contains(&c) {
                c + 0x20
            } else {
                c
            });
            i += 1;
        }
    }
    units_to_pkl_string(&out)
}

fn normalize_host(host: &PklString) -> PklString {
    const PCT_25: &[u16] = &[0x25, 0x32, 0x35];
    let units: Vec<u16> = host.encode_utf16().collect();
    if !is_ip_literal(&units) {
        return to_lower_ascii_outside_octets(&normalize_percent(host));
    }
    if let Some(zone) = index_of_slice(&units, PCT_25, 0) {
        to_lower_ascii_units(&units[..zone]).concat(&units_to_pkl_string(&units[zone..]))
    } else {
        to_lower_ascii_units(&units)
    }
}

fn normalize_path(url: &ParsedUrl) -> PklString {
    let path = normalize_percent(&url.path);
    if path.is_empty() {
        return if url.host.is_none() {
            path
        } else {
            PklString::from("/")
        };
    }
    if path.starts_with("/") {
        remove_dot_segments(&path, url.host.is_some())
    } else {
        path
    }
}

pub(crate) fn normalize_url(url: &ParsedUrl) -> ParsedUrl {
    ParsedUrl {
        scheme: url.scheme.as_ref().map(|s| {
            let units: Vec<u16> = s.encode_utf16().collect();
            to_lower_ascii_units(&units)
        }),
        user_info: url.user_info.as_ref().map(normalize_percent),
        host: url.host.as_ref().map(normalize_host),
        port: url.port.clone(),
        path: normalize_path(url),
        query: url.query.as_ref().map(normalize_percent),
        fragment: url.fragment.as_ref().map(normalize_percent),
    }
}

pub(crate) fn is_equivalent_url(left: &ParsedUrl, right: &ParsedUrl) -> bool {
    normalize_url(left) == normalize_url(right)
}

// ==================== VM Operations & Cooperative Run ====================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    // Module-level functions
    UrlConstructor,
    EncodeUrlComponent,
    DecodeUrlComponent,
    BuildQuery,
    ParseQuery,
    // Url external properties
    Authority,
    HostKind,
    ZoneId,
    PathSegments,
    QueryParameters,
    Normalized,
    // Url external methods
    Resolve,
    Equals,
    ToString,
    IsValidUserInfo,
    IsValidScheme,
    IsValidHost,
    IsValidPath,
    IsValidQuery,
    IsValidFragment,
}

impl Operation {
    pub(crate) fn property_binding(member: &PklString) -> Option<Self> {
        match member.as_str()? {
            "#Url.authority" => Some(Self::Authority),
            "#Url.hostKind" => Some(Self::HostKind),
            "#Url.zoneId" => Some(Self::ZoneId),
            "#Url.pathSegments" => Some(Self::PathSegments),
            "#Url.queryParameters" => Some(Self::QueryParameters),
            "#Url.normalized" => Some(Self::Normalized),
            _ => None,
        }
    }

    pub(crate) fn method_binding(member: &PklString) -> Option<Self> {
        match member.as_str()? {
            "#Url" => Some(Self::UrlConstructor),
            "#encodeUrlComponent" => Some(Self::EncodeUrlComponent),
            "#decodeUrlComponent" => Some(Self::DecodeUrlComponent),
            "#buildQuery" => Some(Self::BuildQuery),
            "#parseQuery" => Some(Self::ParseQuery),
            "#Url.resolve" => Some(Self::Resolve),
            "#Url.equals" => Some(Self::Equals),
            "#Url.toString" => Some(Self::ToString),
            "#Url.isValidUserInfo" => Some(Self::IsValidUserInfo),
            "#Url.isValidScheme" => Some(Self::IsValidScheme),
            "#Url.isValidHost" => Some(Self::IsValidHost),
            "#Url.isValidPath" => Some(Self::IsValidPath),
            "#Url.isValidQuery" => Some(Self::IsValidQuery),
            "#Url.isValidFragment" => Some(Self::IsValidFragment),
            _ => None,
        }
    }
}

const URL_FIELDS: [&str; 7] = [
    "scheme",
    "rawUserInfo",
    "rawHost",
    "rawPort",
    "rawPath",
    "rawQuery",
    "rawFragment",
];

#[derive(Clone)]
struct ReadParsedState {
    object: ObjectId,
    next_index: usize,
    scheme: Option<PklString>,
    user_info: Option<PklString>,
    host: Option<PklString>,
    port: Option<PklString>,
    path: PklString,
    query: Option<PklString>,
    fragment: Option<PklString>,
}

impl ReadParsedState {
    fn new(object: ObjectId) -> Self {
        Self {
            object,
            next_index: 0,
            scheme: None,
            user_info: None,
            host: None,
            port: None,
            path: PklString::default(),
            query: None,
            fragment: None,
        }
    }

    fn record(&mut self, index: usize, value: Value) -> Result<(), RuntimeError> {
        let opt = match value {
            Value::Null | Value::NullWithDefault(_) => None,
            Value::String(s) => Some(s),
            _ => return Err(invalid("Url string property")),
        };
        match index {
            0 => self.scheme = opt,
            1 => self.user_info = opt,
            2 => self.host = opt,
            3 => self.port = opt,
            4 => self.path = opt.ok_or_else(|| invalid("Url.rawPath string"))?,
            5 => self.query = opt,
            6 => self.fragment = opt,
            _ => unreachable!(),
        }
        Ok(())
    }

    fn finish(self) -> ParsedUrl {
        ParsedUrl {
            scheme: self.scheme,
            user_info: self.user_info,
            host: self.host,
            port: self.port,
            path: self.path,
            query: self.query,
            fragment: self.fragment,
        }
    }
}

#[derive(Clone)]
enum NetTask {
    Authority {
        url: ObjectId,
        step: u8,
        host: Option<PklString>,
        user_info: Option<PklString>,
    },
    SingleProp {
        url: ObjectId,
        op: Operation,
    },
    ReadForToString(ReadParsedState),
    ReadForNormalized(ReadParsedState),
    ResolveString {
        base: ReadParsedState,
        ref_str: PklString,
    },
    ResolveUrl {
        base: Option<ParsedUrl>,
        state: ReadParsedState,
        other: ObjectId,
    },
    EqualsUrl {
        left: Option<ParsedUrl>,
        state: ReadParsedState,
        other: ObjectId,
    },
    BuildQuery {
        mapping: ObjectId,
        entries: Vec<CollectionMember>,
        entry_pos: usize,
        current_key: Option<PklString>,
        listing: Option<ObjectId>,
        elements: Vec<CollectionMember>,
        elem_pos: usize,
        awaiting_listing: bool,
        awaiting_elem: bool,
        out: String,
        is_first: bool,
    },
}

#[derive(Clone)]
pub(super) struct Run {
    task: NetTask,
    awaiting_value: bool,
}

impl Run {
    pub(super) fn roots(&self, roots: &mut Vec<Value>) {
        match &self.task {
            NetTask::Authority { url, .. } | NetTask::SingleProp { url, .. } => {
                roots.push(Value::Object(*url));
            }
            NetTask::ReadForToString(state)
            | NetTask::ReadForNormalized(state)
            | NetTask::ResolveString { base: state, .. } => {
                roots.push(Value::Object(state.object));
            }
            NetTask::ResolveUrl { state, other, .. } | NetTask::EqualsUrl { state, other, .. } => {
                roots.push(Value::Object(state.object));
                roots.push(Value::Object(*other));
            }
            NetTask::BuildQuery {
                mapping,
                entries,
                listing,
                elements,
                ..
            } => {
                roots.push(Value::Object(*mapping));
                if let Some(id) = listing {
                    roots.push(Value::Object(*id));
                }
                for m in entries {
                    roots.push(m.key.clone());
                }
                for m in elements {
                    roots.push(m.key.clone());
                }
            }
        }
    }
}

fn cannot_parse_url_error(input: &PklString, hint: PklString) -> RuntimeError {
    let mut error = RuntimeError::new(
        ErrorKind::Type,
        PklString::from("Cannot parse `")
            .concat(input)
            .concat(&"` as a URL.".into()),
    );
    error.hint = Some(hint);
    error
}

fn check_percent_encoding_error(
    value: &PklString,
    message_prefix: &str,
    message_suffix: &str,
) -> Result<(), RuntimeError> {
    if let Some(hint) = percent_encoding_failure(value) {
        let mut error = RuntimeError::new(
            ErrorKind::Type,
            PklString::from(message_prefix)
                .concat(value)
                .concat(&message_suffix.into()),
        );
        error.hint = Some(hint);
        return Err(error);
    }
    Ok(())
}

impl Vm {
    fn net_url_class(&self) -> Result<ObjectId, RuntimeError> {
        let module_id = match self.modules_stdlib.get("pkl:net") {
            Some(CachedModule::Value(id)) => *id,
            _ => return Err(invalid("pkl:net module is not initialized")),
        };
        let key = CacheKey {
            owner: None,
            name: "Url".into(),
            method: false,
            entry: false,
        };
        let Value::Class(class_id) = self
            .cached_slot(module_id, &key)?
            .ok_or_else(|| invalid("pkl:net#Url class is not initialized"))?
        else {
            return Err(invalid("pkl:net#Url is not a class"));
        };
        Ok(class_id)
    }

    fn create_url_object(&mut self, parsed: ParsedUrl) -> Result<Value, RuntimeError> {
        let class_id = self.net_url_class()?;
        let opt_val = |opt: &Option<PklString>| match opt {
            Some(s) => Value::String(s.clone()),
            None => Value::Null,
        };
        let properties = vec![
            ("scheme", opt_val(&parsed.scheme)),
            ("rawUserInfo", opt_val(&parsed.user_info)),
            ("rawHost", opt_val(&parsed.host)),
            ("rawPort", opt_val(&parsed.port)),
            ("rawPath", Value::String(parsed.path.clone())),
            ("rawQuery", opt_val(&parsed.query)),
            ("rawFragment", opt_val(&parsed.fragment)),
        ];
        let id = self.instantiate_typed(class_id, properties)?;
        self.heap.get_mut(id)?.cold_mut().parsed_url = Some(Arc::new(parsed));
        Ok(Value::Object(id))
    }

    fn create_query_mapping(&mut self, query: &PklString) -> Result<Value, RuntimeError> {
        let params = query_parameters(query);
        let listing_class = self.canonical_builtin_class(classes::BuiltinClass::Listing);
        let listing_proto = self.heap.get_class(listing_class)?.prototype;
        let mapping_class = self.canonical_builtin_class(classes::BuiltinClass::Mapping);
        let mapping_proto = self.heap.get_class(mapping_class)?.prototype;

        let mut mapping = Object {
            parent: Some(mapping_proto),
            collection_kind: CollectionKind::Mapping,
            ..Object::default()
        };
        for (entry_idx, (key, vals)) in params.into_iter().enumerate() {
            let mut listing = Object {
                parent: Some(listing_proto),
                collection_kind: CollectionKind::Listing,
                length: vals.len(),
                ..Object::default()
            };
            for (elem_idx, val) in vals.into_iter().enumerate() {
                let name: PklString = format!("\0net:e{elem_idx}").into();
                listing.collection_members.push(CollectionMember {
                    key: Value::Int((elem_idx as i64).into()),
                    name: name.clone(),
                    kind: CollectionMemberKind::Element,
                });
                listing.members.push(Member {
                    flags: 0,
                    name: name.clone(),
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
                        name,
                        method: false,
                        entry: true,
                    },
                    Value::String(val),
                );
            }
            let listing_id = self.heap.allocate(listing);
            let entry_name: PklString = format!("\0net:m{entry_idx}").into();
            mapping.collection_members.push(CollectionMember {
                key: Value::String(key),
                name: entry_name.clone(),
                kind: CollectionMemberKind::Entry,
            });
            mapping.members.push(Member {
                flags: 0,
                name: entry_name.clone(),
                code: usize::MAX,
                local: false,
                method: false,
                entry: true,
                ty: None,
                type_span: None,
                constant: false,
                fixed: false,
            });
            mapping.member_values.insert(
                CacheKey {
                    owner: None,
                    name: entry_name,
                    method: false,
                    entry: true,
                },
                Value::Object(listing_id),
            );
        }
        Ok(Value::Object(self.heap.allocate(mapping)))
    }

    fn resolve_parsed_urls(
        &mut self,
        base: &ParsedUrl,
        reference: &ParsedUrl,
    ) -> Result<Value, RuntimeError> {
        if base.scheme.is_none() {
            let serialized = base.serialize();
            let mut error = RuntimeError::new(
                ErrorKind::Type,
                PklString::from("Cannot resolve a reference against `")
                    .concat(&serialized)
                    .concat(&"`, which is a relative URL.".into()),
            );
            error.hint = Some("Only a URL that states a scheme can be resolved against.".into());
            return Err(error);
        }
        self.create_url_object(resolve_url(base, reference))
    }

    fn net_args(&self, arity: usize) -> Result<Vec<Value>, RuntimeError> {
        let frame = self
            .frames
            .last()
            .ok_or_else(|| invalid("pkl:net call outside frame"))?;
        let start = frame
            .environment
            .locals
            .len()
            .checked_sub(arity)
            .ok_or_else(|| invalid("pkl:net argument frame"))?;
        Ok(frame.environment.locals[start..].to_vec())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn begin_net_call(&mut self, operation: Operation) -> Result<(), RuntimeError> {
        match operation {
            Operation::UrlConstructor => {
                let args = self.net_args(1)?;
                let Value::String(input) = &args[0] else {
                    return Err(invalid("net.Url argument"));
                };
                let parsed =
                    parse_url(input).map_err(|hint| cannot_parse_url_error(input, hint))?;
                let obj = self.create_url_object(parsed)?;
                self.stack.push(obj);
            }
            Operation::EncodeUrlComponent => {
                let args = self.net_args(1)?;
                let Value::String(value) = &args[0] else {
                    return Err(invalid("net.encodeUrlComponent argument"));
                };
                self.stack.push(Value::String(encode_url_component(value)));
            }
            Operation::DecodeUrlComponent => {
                let args = self.net_args(1)?;
                let Value::String(value) = &args[0] else {
                    return Err(invalid("net.decodeUrlComponent argument"));
                };
                check_percent_encoding_error(value, "Cannot percent-decode `", "`.")?;
                self.stack.push(Value::String(decode_percent(value, false)));
            }
            Operation::ParseQuery => {
                let args = self.net_args(1)?;
                let Value::String(query) = &args[0] else {
                    return Err(invalid("net.parseQuery argument"));
                };
                check_percent_encoding_error(query, "Cannot parse `", "` as a query.")?;
                let mapping = self.create_query_mapping(query)?;
                self.stack.push(mapping);
            }
            Operation::BuildQuery => {
                let args = self.net_args(1)?;
                let mapping = args[0].as_object()?;
                let entries = collections::ordered_members(&self.heap, mapping)?;
                if entries.is_empty() {
                    self.stack.push(Value::string(""));
                    return Ok(());
                }
                self.frames.last_mut().expect("active frame").net_run = Some(Box::new(Run {
                    task: NetTask::BuildQuery {
                        mapping,
                        entries,
                        entry_pos: 0,
                        current_key: None,
                        listing: None,
                        elements: Vec::new(),
                        elem_pos: 0,
                        awaiting_listing: false,
                        awaiting_elem: false,
                        out: String::new(),
                        is_first: true,
                    },
                    awaiting_value: false,
                }));
            }
            Operation::IsValidUserInfo => {
                let args = self.net_args(1)?;
                let Value::String(value) = &args[0] else {
                    return Err(invalid("Url.isValidUserInfo argument"));
                };
                self.stack.push(Value::Bool(is_valid_user_info(value)));
            }
            Operation::IsValidScheme => {
                let args = self.net_args(1)?;
                let Value::String(value) = &args[0] else {
                    return Err(invalid("Url.isValidScheme argument"));
                };
                self.stack.push(Value::Bool(is_valid_scheme(value)));
            }
            Operation::IsValidHost => {
                let args = self.net_args(1)?;
                let Value::String(value) = &args[0] else {
                    return Err(invalid("Url.isValidHost argument"));
                };
                self.stack.push(Value::Bool(is_valid_host(value)));
            }
            Operation::IsValidPath => {
                let args = self.net_args(3)?;
                let (Value::String(value), Value::Bool(has_scheme), Value::Bool(has_authority)) =
                    (&args[0], &args[1], &args[2])
                else {
                    return Err(invalid("Url.isValidPath arguments"));
                };
                self.stack.push(Value::Bool(is_valid_path(
                    value,
                    *has_scheme,
                    *has_authority,
                )));
            }
            Operation::IsValidQuery | Operation::IsValidFragment => {
                let args = self.net_args(1)?;
                let Value::String(value) = &args[0] else {
                    return Err(invalid("Url.isValidQuery/Fragment argument"));
                };
                self.stack
                    .push(Value::Bool(is_valid_query_or_fragment(value)));
            }
            Operation::Authority => {
                let url = self.this_receiver()?.as_object()?;
                if let Some(parsed) = self.heap.get(url)?.parsed_url() {
                    let result = match parsed.authority() {
                        Some(auth) => Value::String(auth),
                        None => Value::Null,
                    };
                    self.stack.push(result);
                    return Ok(());
                }
                self.frames.last_mut().expect("active frame").net_run = Some(Box::new(Run {
                    task: NetTask::Authority {
                        url,
                        step: 0,
                        host: None,
                        user_info: None,
                    },
                    awaiting_value: false,
                }));
            }
            Operation::HostKind
            | Operation::ZoneId
            | Operation::PathSegments
            | Operation::QueryParameters => {
                let url = self.this_receiver()?.as_object()?;
                if let Some(parsed) = self.heap.get(url)?.parsed_url().cloned() {
                    let result = self.finish_single_prop_parsed(operation, &parsed)?;
                    self.stack.push(result);
                    return Ok(());
                }
                self.frames.last_mut().expect("active frame").net_run = Some(Box::new(Run {
                    task: NetTask::SingleProp { url, op: operation },
                    awaiting_value: false,
                }));
            }
            Operation::ToString => {
                let url = self.this_receiver()?.as_object()?;
                if let Some(parsed) = self.heap.get(url)?.parsed_url().cloned() {
                    self.stack.push(Value::String(parsed.serialize()));
                    return Ok(());
                }
                self.frames.last_mut().expect("active frame").net_run = Some(Box::new(Run {
                    task: NetTask::ReadForToString(ReadParsedState::new(url)),
                    awaiting_value: false,
                }));
            }
            Operation::Normalized => {
                let url = self.this_receiver()?.as_object()?;
                if let Some(parsed) = self.heap.get(url)?.parsed_url().cloned() {
                    let obj = self.create_url_object(normalize_url(&parsed))?;
                    self.stack.push(obj);
                    return Ok(());
                }
                self.frames.last_mut().expect("active frame").net_run = Some(Box::new(Run {
                    task: NetTask::ReadForNormalized(ReadParsedState::new(url)),
                    awaiting_value: false,
                }));
            }
            Operation::Resolve => {
                let url = self.this_receiver()?.as_object()?;
                let args = self.net_args(1)?;
                match &args[0] {
                    Value::String(ref_str) => {
                        if let Some(base) = self.heap.get(url)?.parsed_url().cloned() {
                            let reference = parse_url(ref_str)
                                .map_err(|hint| cannot_parse_url_error(ref_str, hint))?;
                            let obj = self.resolve_parsed_urls(&base, &reference)?;
                            self.stack.push(obj);
                            return Ok(());
                        }
                        self.frames.last_mut().expect("active frame").net_run =
                            Some(Box::new(Run {
                                task: NetTask::ResolveString {
                                    base: ReadParsedState::new(url),
                                    ref_str: ref_str.clone(),
                                },
                                awaiting_value: false,
                            }));
                    }
                    Value::Object(other) => {
                        let other = *other;
                        let base_cached = self.heap.get(url)?.parsed_url().cloned();
                        let other_cached = self.heap.get(other)?.parsed_url().cloned();
                        if let (Some(base), Some(reference)) =
                            (base_cached.as_ref(), other_cached.as_ref())
                        {
                            let obj = self.resolve_parsed_urls(base, reference)?;
                            self.stack.push(obj);
                            return Ok(());
                        }
                        let task = if let Some(base) = base_cached {
                            NetTask::ResolveUrl {
                                base: Some((*base).clone()),
                                state: ReadParsedState::new(other),
                                other,
                            }
                        } else {
                            NetTask::ResolveUrl {
                                base: None,
                                state: ReadParsedState::new(url),
                                other,
                            }
                        };
                        self.frames.last_mut().expect("active frame").net_run =
                            Some(Box::new(Run {
                                task,
                                awaiting_value: false,
                            }));
                    }
                    _ => return Err(invalid("Url.resolve argument")),
                }
            }
            Operation::Equals => {
                let url = self.this_receiver()?.as_object()?;
                let args = self.net_args(1)?;
                let other = args[0].as_object()?;
                let left_cached = self.heap.get(url)?.parsed_url().cloned();
                let right_cached = self.heap.get(other)?.parsed_url().cloned();
                if let (Some(left), Some(right)) = (left_cached.as_ref(), right_cached.as_ref()) {
                    self.stack.push(Value::Bool(is_equivalent_url(left, right)));
                    return Ok(());
                }
                let task = if let Some(left) = left_cached {
                    NetTask::EqualsUrl {
                        left: Some((*left).clone()),
                        state: ReadParsedState::new(other),
                        other,
                    }
                } else {
                    NetTask::EqualsUrl {
                        left: None,
                        state: ReadParsedState::new(url),
                        other,
                    }
                };
                self.frames.last_mut().expect("active frame").net_run = Some(Box::new(Run {
                    task,
                    awaiting_value: false,
                }));
            }
        }
        Ok(())
    }

    fn finish_single_prop_parsed(
        &mut self,
        op: Operation,
        parsed: &ParsedUrl,
    ) -> Result<Value, RuntimeError> {
        Ok(match op {
            Operation::HostKind => match &parsed.host {
                None => Value::Null,
                Some(h) => Value::string(host_kind(h)),
            },
            Operation::ZoneId => match &parsed.host {
                None => Value::Null,
                Some(h) => match zone_id(h) {
                    Some(z) => Value::String(z),
                    None => Value::Null,
                },
            },
            Operation::PathSegments => {
                let elems: Vec<Value> = segments(&parsed.path)
                    .into_iter()
                    .map(Value::String)
                    .collect();
                Value::Object(self.build_strict_list(elems))
            }
            Operation::QueryParameters => match &parsed.query {
                None => Value::Null,
                Some(q) => self.create_query_mapping(q)?,
            },
            _ => unreachable!(),
        })
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn step_net(&mut self) -> Result<(), RuntimeError> {
        let frame_index = self.frames.len() - 1;
        let mut run = self.frames[frame_index]
            .net_run
            .take()
            .ok_or_else(|| invalid("missing net continuation"))?;

        loop {
            match &mut run.task {
                NetTask::Authority {
                    url,
                    step,
                    host,
                    user_info,
                } => {
                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let value = self.pop()?;
                        let opt = match value {
                            Value::Null | Value::NullWithDefault(_) => None,
                            Value::String(s) => Some(s),
                            _ => return Err(invalid("Url authority component")),
                        };
                        match *step {
                            1 => {
                                if opt.is_none() {
                                    self.stack.push(Value::Null);
                                    return Ok(());
                                }
                                *host = opt;
                            }
                            2 => *user_info = opt,
                            3 => {
                                let auth = serialize_authority(
                                    user_info.as_ref(),
                                    host.as_ref().expect("host set"),
                                    opt.as_ref(),
                                );
                                self.stack.push(Value::String(auth));
                                return Ok(());
                            }
                            _ => unreachable!(),
                        }
                    }
                    let prop = match *step {
                        0 => "rawHost",
                        1 => "rawUserInfo",
                        2 => "rawPort",
                        _ => unreachable!(),
                    };
                    let url = *url;
                    *step += 1;
                    run.awaiting_value = true;
                    self.frames[frame_index].net_run = Some(run);
                    self.force(url, url, prop.into(), false, true, false)?;
                    if self.frames.len() == frame_index + 1 {
                        run = self.frames[frame_index].net_run.take().expect("net run");
                        continue;
                    }
                    return Ok(());
                }
                NetTask::SingleProp { url, op } => {
                    let op = *op;
                    if run.awaiting_value {
                        let value = self.pop()?;
                        let result = match op {
                            Operation::HostKind => match value {
                                Value::Null | Value::NullWithDefault(_) => Value::Null,
                                Value::String(h) => Value::string(host_kind(&h)),
                                _ => return Err(invalid("Url.rawHost string")),
                            },
                            Operation::ZoneId => match value {
                                Value::Null | Value::NullWithDefault(_) => Value::Null,
                                Value::String(h) => match zone_id(&h) {
                                    Some(z) => Value::String(z),
                                    None => Value::Null,
                                },
                                _ => return Err(invalid("Url.rawHost string")),
                            },
                            Operation::PathSegments => {
                                let Value::String(path) = value else {
                                    return Err(invalid("Url.rawPath string"));
                                };
                                let elems: Vec<Value> =
                                    segments(&path).into_iter().map(Value::String).collect();
                                Value::Object(self.build_strict_list(elems))
                            }
                            Operation::QueryParameters => match value {
                                Value::Null | Value::NullWithDefault(_) => Value::Null,
                                Value::String(q) => self.create_query_mapping(&q)?,
                                _ => return Err(invalid("Url.rawQuery string")),
                            },
                            _ => unreachable!(),
                        };
                        self.stack.push(result);
                        return Ok(());
                    }
                    let prop = match op {
                        Operation::HostKind | Operation::ZoneId => "rawHost",
                        Operation::PathSegments => "rawPath",
                        Operation::QueryParameters => "rawQuery",
                        _ => unreachable!(),
                    };
                    let url = *url;
                    run.awaiting_value = true;
                    self.frames[frame_index].net_run = Some(run);
                    self.force(url, url, prop.into(), false, true, false)?;
                    if self.frames.len() == frame_index + 1 {
                        run = self.frames[frame_index].net_run.take().expect("net run");
                        continue;
                    }
                    return Ok(());
                }
                NetTask::ReadForToString(state) => {
                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let value = self.pop()?;
                        state.record(state.next_index - 1, value)?;
                    }
                    if state.next_index < URL_FIELDS.len() {
                        let prop = URL_FIELDS[state.next_index];
                        let obj = state.object;
                        state.next_index += 1;
                        run.awaiting_value = true;
                        self.frames[frame_index].net_run = Some(run);
                        self.force(obj, obj, prop.into(), false, true, false)?;
                        if self.frames.len() == frame_index + 1 {
                            run = self.frames[frame_index].net_run.take().expect("net run");
                            continue;
                        }
                        return Ok(());
                    }
                    let obj = state.object;
                    let parsed = state.clone().finish();
                    let serialized = parsed.serialize();
                    self.heap.get_mut(obj)?.cold_mut().parsed_url = Some(Arc::new(parsed));
                    self.stack.push(Value::String(serialized));
                    return Ok(());
                }
                NetTask::ReadForNormalized(state) => {
                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let value = self.pop()?;
                        state.record(state.next_index - 1, value)?;
                    }
                    if state.next_index < URL_FIELDS.len() {
                        let prop = URL_FIELDS[state.next_index];
                        let obj = state.object;
                        state.next_index += 1;
                        run.awaiting_value = true;
                        self.frames[frame_index].net_run = Some(run);
                        self.force(obj, obj, prop.into(), false, true, false)?;
                        if self.frames.len() == frame_index + 1 {
                            run = self.frames[frame_index].net_run.take().expect("net run");
                            continue;
                        }
                        return Ok(());
                    }
                    let obj = state.object;
                    let parsed = state.clone().finish();
                    let normalized = normalize_url(&parsed);
                    self.heap.get_mut(obj)?.cold_mut().parsed_url = Some(Arc::new(parsed));
                    let result = self.create_url_object(normalized)?;
                    self.stack.push(result);
                    return Ok(());
                }
                NetTask::ResolveString { base, ref_str } => {
                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let value = self.pop()?;
                        base.record(base.next_index - 1, value)?;
                    }
                    if base.next_index < URL_FIELDS.len() {
                        let prop = URL_FIELDS[base.next_index];
                        let obj = base.object;
                        base.next_index += 1;
                        run.awaiting_value = true;
                        self.frames[frame_index].net_run = Some(run);
                        self.force(obj, obj, prop.into(), false, true, false)?;
                        if self.frames.len() == frame_index + 1 {
                            run = self.frames[frame_index].net_run.take().expect("net run");
                            continue;
                        }
                        return Ok(());
                    }
                    let obj = base.object;
                    let parsed_base = base.clone().finish();
                    let ref_str = ref_str.clone();
                    self.heap.get_mut(obj)?.cold_mut().parsed_url =
                        Some(Arc::new(parsed_base.clone()));
                    let reference = parse_url(&ref_str)
                        .map_err(|hint| cannot_parse_url_error(&ref_str, hint))?;
                    let result = self.resolve_parsed_urls(&parsed_base, &reference)?;
                    self.stack.push(result);
                    return Ok(());
                }
                NetTask::ResolveUrl { base, state, other } => {
                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let value = self.pop()?;
                        state.record(state.next_index - 1, value)?;
                    }
                    if state.next_index < URL_FIELDS.len() {
                        let prop = URL_FIELDS[state.next_index];
                        let obj = state.object;
                        state.next_index += 1;
                        run.awaiting_value = true;
                        self.frames[frame_index].net_run = Some(run);
                        self.force(obj, obj, prop.into(), false, true, false)?;
                        if self.frames.len() == frame_index + 1 {
                            run = self.frames[frame_index].net_run.take().expect("net run");
                            continue;
                        }
                        return Ok(());
                    }
                    let obj = state.object;
                    let parsed = state.clone().finish();
                    self.heap.get_mut(obj)?.cold_mut().parsed_url = Some(Arc::new(parsed.clone()));
                    if let Some(parsed_base) = base.take() {
                        let result = self.resolve_parsed_urls(&parsed_base, &parsed)?;
                        self.stack.push(result);
                        return Ok(());
                    }
                    let other_id = *other;
                    if let Some(other_cached) = self.heap.get(other_id)?.parsed_url().cloned() {
                        let result = self.resolve_parsed_urls(&parsed, &other_cached)?;
                        self.stack.push(result);
                        return Ok(());
                    }
                    *base = Some(parsed);
                    *state = ReadParsedState::new(other_id);
                    continue;
                }
                NetTask::EqualsUrl { left, state, other } => {
                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let value = self.pop()?;
                        state.record(state.next_index - 1, value)?;
                    }
                    if state.next_index < URL_FIELDS.len() {
                        let prop = URL_FIELDS[state.next_index];
                        let obj = state.object;
                        state.next_index += 1;
                        run.awaiting_value = true;
                        self.frames[frame_index].net_run = Some(run);
                        self.force(obj, obj, prop.into(), false, true, false)?;
                        if self.frames.len() == frame_index + 1 {
                            run = self.frames[frame_index].net_run.take().expect("net run");
                            continue;
                        }
                        return Ok(());
                    }
                    let obj = state.object;
                    let parsed = state.clone().finish();
                    self.heap.get_mut(obj)?.cold_mut().parsed_url = Some(Arc::new(parsed.clone()));
                    if let Some(parsed_left) = left.take() {
                        self.stack
                            .push(Value::Bool(is_equivalent_url(&parsed_left, &parsed)));
                        return Ok(());
                    }
                    let other_id = *other;
                    if let Some(other_cached) = self.heap.get(other_id)?.parsed_url().cloned() {
                        self.stack
                            .push(Value::Bool(is_equivalent_url(&parsed, &other_cached)));
                        return Ok(());
                    }
                    *left = Some(parsed);
                    *state = ReadParsedState::new(other_id);
                    continue;
                }
                NetTask::BuildQuery {
                    mapping,
                    entries,
                    entry_pos,
                    current_key,
                    listing,
                    elements,
                    elem_pos,
                    awaiting_listing,
                    awaiting_elem,
                    out,
                    is_first,
                } => {
                    if *awaiting_elem {
                        *awaiting_elem = false;
                        let Value::String(val) = self.pop()? else {
                            return Err(invalid("buildQuery listing element string"));
                        };
                        if *is_first {
                            *is_first = false;
                        } else {
                            out.push('&');
                        }
                        encode_form_into(out, current_key.as_ref().expect("current key"));
                        out.push('=');
                        encode_form_into(out, &val);
                    }
                    if *awaiting_listing {
                        *awaiting_listing = false;
                        let listing_id = self.pop()?.as_object()?;
                        *elements = collections::ordered_members(&self.heap, listing_id)?;
                        *listing = Some(listing_id);
                        *elem_pos = 0;
                    }
                    if let Some(listing_id) = *listing {
                        if *elem_pos < elements.len() {
                            let member = elements[*elem_pos].clone();
                            *elem_pos += 1;
                            *awaiting_elem = true;
                            self.frames[frame_index].net_run = Some(run);
                            self.force_collection_member(listing_id, member)?;
                            if self.frames.len() == frame_index + 1 {
                                run = self.frames[frame_index].net_run.take().expect("net run");
                                continue;
                            }
                            return Ok(());
                        }
                        *listing = None;
                        elements.clear();
                    }
                    if *entry_pos < entries.len() {
                        let member = entries[*entry_pos].clone();
                        *entry_pos += 1;
                        let key_str = match &member.key {
                            Value::String(s) => s.clone(),
                            other => crate::vm::scalar_string(other)?,
                        };
                        *current_key = Some(key_str);
                        *awaiting_listing = true;
                        let mapping_id = *mapping;
                        self.frames[frame_index].net_run = Some(run);
                        self.force_collection_member(mapping_id, member)?;
                        if self.frames.len() == frame_index + 1 {
                            run = self.frames[frame_index].net_run.take().expect("net run");
                            continue;
                        }
                        return Ok(());
                    }
                    let result = std::mem::take(out);
                    self.stack.push(Value::string(result));
                    return Ok(());
                }
            }
        }
    }
}
