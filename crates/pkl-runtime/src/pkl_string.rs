//! Pkl strings retain Java UTF-16 code units, including unmatched surrogates.
//!
//! Well-formed strings use UTF-8 storage. The UTF-16 representation is canonical:
//! it is used only when at least one surrogate is unmatched. Encoding for a Java
//! UTF-8 writer is an explicit boundary operation, never a value conversion.
use std::{cmp::Ordering, fmt, sync::Arc};

#[cfg(target_pointer_width = "64")]
const INLINE_CAP: usize = 22;
#[cfg(not(target_pointer_width = "64"))]
const INLINE_CAP: usize = 10;

#[derive(Clone)]
pub struct PklString(Repr, crate::value_identity::Token);

impl PartialEq for PklString {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Repr::Inline { len: al, bytes: ab }, Repr::Inline { len: bl, bytes: bb }) => {
                // Inline constructors zero-fill unused bytes. Compare a fixed-width array.
                al == bl && ab == bb
            }
            (Repr::Utf8(a), Repr::Utf8(b)) => Arc::ptr_eq(a, b) || a.as_bytes() == b.as_bytes(),
            (Repr::Inline { len, bytes }, Repr::Utf8(b))
            | (Repr::Utf8(b), Repr::Inline { len, bytes }) => {
                bytes[..usize::from(*len)] == *b.as_bytes()
            }
            (Repr::Utf16(a), Repr::Utf16(b)) => Arc::ptr_eq(a, b) || a.as_ref() == b.as_ref(),
            _ => false,
        }
    }
}
impl Eq for PklString {}

impl std::hash::Hash for PklString {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match &self.0 {
            Repr::Inline { len, bytes } => {
                0u8.hash(state);
                bytes[..usize::from(*len)].hash(state);
            }
            Repr::Utf8(s) => {
                0u8.hash(state);
                s.as_bytes().hash(state);
            }
            Repr::Utf16(u) => {
                1u8.hash(state);
                u.as_ref().hash(state);
            }
        }
    }
}

#[derive(Clone)]
enum Repr {
    Inline { len: u8, bytes: [u8; INLINE_CAP] },
    Utf8(Arc<str>),
    Utf16(Arc<[u16]>),
}

// Inline SSO must not grow `PklString` or `Value` on either 64-bit native or 32-bit wasm32.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<Repr>() == 24);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<Repr>() == 12);

impl Repr {
    #[inline]
    const fn empty_inline() -> Self {
        Self::Inline {
            len: 0,
            bytes: [0u8; INLINE_CAP],
        }
    }

    #[inline]
    fn from_str(text: &str) -> Self {
        if text.len() <= INLINE_CAP {
            let mut bytes = [0u8; INLINE_CAP];
            bytes[..text.len()].copy_from_slice(text.as_bytes());
            Self::Inline {
                len: text.len() as u8,
                bytes,
            }
        } else {
            Self::Utf8(text.into())
        }
    }

    #[inline]
    fn as_utf8_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Inline { len, bytes } => Some(&bytes[..usize::from(*len)]),
            Self::Utf8(text) => Some(text.as_bytes()),
            Self::Utf16(_) => None,
        }
    }

    #[inline]
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Inline { len, bytes } => std::str::from_utf8(&bytes[..usize::from(*len)]).ok(),
            Self::Utf8(text) => Some(text),
            Self::Utf16(_) => None,
        }
    }
}

impl PklString {
    /// AstBuilder emits Java's canonical empty literal for an empty source
    /// string. Host-provided empty Strings keep their own allocation identity.
    pub(crate) fn source_literal(&self) -> Self {
        if self.is_empty() {
            Self(
                Repr::empty_inline(),
                crate::value_identity::Token::empty_string(),
            )
        } else {
            self.clone()
        }
    }
    pub(crate) fn reference(&self) -> crate::value_identity::Token {
        self.1
    }
    pub(crate) fn join(values: &[Self], separator: &str) -> Self {
        let mut builder = PklStringBuilder::default();
        for (index, value) in values.iter().enumerate() {
            if index > 0 {
                builder.push_str(separator);
            }
            builder.push_value(value);
        }
        builder.finish()
    }

    pub fn from_utf16(units: impl Into<Vec<u16>>) -> Self {
        let units = units.into();
        match String::from_utf16(&units) {
            Ok(text) => text.into(),
            Err(_) => Self(
                Repr::Utf16(units.into()),
                crate::value_identity::Token::fresh(),
            ),
        }
    }

    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        self.0.as_str()
    }

    #[inline]
    pub(crate) fn is_utf8(&self) -> bool {
        !matches!(self.0, Repr::Utf16(_))
    }

    #[inline]
    pub(crate) fn as_utf8_bytes(&self) -> Option<&[u8]> {
        self.0.as_utf8_bytes()
    }

    #[inline]
    pub(crate) fn len_bytes(&self) -> usize {
        match &self.0 {
            Repr::Inline { len, .. } => usize::from(*len),
            Repr::Utf8(text) => text.len(),
            Repr::Utf16(units) => units.len().saturating_mul(2),
        }
    }

    pub fn encode_utf16(&self) -> impl Iterator<Item = u16> + Clone + '_ {
        match &self.0 {
            Repr::Inline { .. } | Repr::Utf8(_) => {
                Units::Utf8(self.0.as_str().expect("valid UTF-8").encode_utf16())
            }
            Repr::Utf16(units) => Units::Utf16(units.iter().copied()),
        }
    }

    pub fn code_point_len(&self) -> usize {
        match &self.0 {
            Repr::Inline { .. } | Repr::Utf8(_) => {
                self.0.as_str().expect("valid UTF-8").chars().count()
            }
            Repr::Utf16(units) => char::decode_utf16(units.iter().copied()).count(),
        }
    }

    /// Select one Java code point, retaining an unmatched surrogate as a unit.
    pub(crate) fn code_point_at(&self, index: usize) -> Option<Self> {
        match &self.0 {
            Repr::Inline { .. } | Repr::Utf8(_) => self
                .0
                .as_str()
                .expect("valid UTF-8")
                .chars()
                .nth(index)
                .map(|point| Self::from(&*point.encode_utf8(&mut [0u8; 4]))),
            Repr::Utf16(units) => {
                char::decode_utf16(units.iter().copied())
                    .nth(index)
                    .map(|point| match point {
                        Ok(point) => Self::from(&*point.encode_utf8(&mut [0u8; 4])),
                        Err(point) => Self::from_utf16(vec![point.unpaired_surrogate()]),
                    })
            }
        }
    }

    /// Pinned StringNodes uses code-point offsets, counting an unpaired
    /// surrogate as one point. The error holds the index and its lower bound.
    pub(crate) fn substring_code_points(
        &self,
        start: i64,
        exclusive_end: i64,
    ) -> Result<Self, (i64, i64)> {
        fn advance(
            units: &mut std::iter::Peekable<impl Iterator<Item = u16>>,
            mut points: i64,
        ) -> Option<usize> {
            let mut count = 0;
            while points > 0 {
                let first = units.next()?;
                count += 1;
                if (0xd800..=0xdbff).contains(&first)
                    && units
                        .peek()
                        .is_some_and(|next| (0xdc00..=0xdfff).contains(next))
                {
                    units.next();
                    count += 1;
                }
                points -= 1;
            }
            (points == 0).then_some(count)
        }

        let mut units = self.encode_utf16().peekable();
        advance(&mut units, start).ok_or((start, 0))?;
        let selected = units.clone();
        // Java evaluates the subtraction as a wrapping long. Validate both
        // offsets before allocating the resulting string.
        let count =
            advance(&mut units, exclusive_end.wrapping_sub(start)).ok_or((exclusive_end, start))?;
        if start == 0 && units.peek().is_none() {
            return Ok(self.clone());
        }
        if count == 0 {
            return Ok(Self(
                Repr::empty_inline(),
                crate::value_identity::Token::empty_string(),
            ));
        }
        Ok(Self::from_utf16(selected.take(count).collect::<Vec<_>>()))
    }

    /// Java String.substring preserves the receiver for the full interval and
    /// returns the canonical empty literal for an empty proper substring.
    pub(crate) fn drop_last_code_points(&self, mut count: u64) -> Self {
        if count == 0 {
            return self.clone();
        }
        let mut units = self.encode_utf16().collect::<Vec<_>>();
        let mut end = units.len();
        while end > 0 && count > 0 {
            end -= 1;
            if (0xdc00..=0xdfff).contains(&units[end])
                && end > 0
                && (0xd800..=0xdbff).contains(&units[end - 1])
            {
                end -= 1;
            }
            count -= 1;
        }
        if end == 0 {
            return Self(
                Repr::empty_inline(),
                crate::value_identity::Token::empty_string(),
            );
        }
        units.truncate(end);
        Self::from_utf16(units)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        match &self.0 {
            Repr::Inline { len, .. } => *len == 0,
            Repr::Utf8(text) => text.is_empty(),
            Repr::Utf16(units) => units.is_empty(),
        }
    }

    /// Pinned StringUtils.isBlank tests Unicode White_Space on Java char units.
    /// Keep its exact 25-unit set independent of Rust and JDK Unicode tables.
    pub(crate) fn is_blank(&self) -> bool {
        self.encode_utf16().all(|unit| {
            matches!(
                unit,
                0x0009..=0x000d
                    | 0x0020
                    | 0x0085
                    | 0x00a0
                    | 0x1680
                    | 0x2000..=0x200a
                    | 0x2028
                    | 0x2029
                    | 0x202f
                    | 0x205f
                    | 0x3000
            )
        })
    }

    /// Match StringBuilder.reverse: reverse UTF-16 units, then restore each
    /// reversed surrogate pair. Originally unmatched low/high surrogates can
    /// become a new pair, so reversing twice need not recover malformed input.
    pub(crate) fn reversed(&self) -> Self {
        let mut units = self.encode_utf16().collect::<Vec<_>>();
        units.reverse();
        let mut index = 0;
        while index + 1 < units.len() {
            if (0xdc00..=0xdfff).contains(&units[index])
                && (0xd800..=0xdbff).contains(&units[index + 1])
            {
                units.swap(index, index + 1);
                index += 2;
            } else {
                index += 1;
            }
        }
        let result = Self::from_utf16(units);
        if result.is_empty() {
            result.source_literal()
        } else {
            result
        }
    }

    pub fn concat(&self, other: &Self) -> Self {
        if let (Some(a), Some(b)) = (self.0.as_utf8_bytes(), other.0.as_utf8_bytes()) {
            if a.is_empty() {
                return Self(other.0.clone(), crate::value_identity::Token::fresh());
            }
            if b.is_empty() {
                return Self(self.0.clone(), crate::value_identity::Token::fresh());
            }
            let total = a.len() + b.len();
            if total <= INLINE_CAP {
                let mut bytes = [0u8; INLINE_CAP];
                bytes[..a.len()].copy_from_slice(a);
                bytes[a.len()..total].copy_from_slice(b);
                return Self(
                    Repr::Inline {
                        len: total as u8,
                        bytes,
                    },
                    crate::value_identity::Token::fresh(),
                );
            }
            if total <= 256 {
                let mut buf = [0u8; 256];
                buf[..a.len()].copy_from_slice(a);
                buf[a.len()..total].copy_from_slice(b);
                let s = std::str::from_utf8(&buf[..total]).expect("valid UTF-8 concat");
                return Self::from(s);
            }
            let mut out = String::with_capacity(total);
            out.push_str(self.0.as_str().expect("valid UTF-8"));
            out.push_str(other.0.as_str().expect("valid UTF-8"));
            return Self::from(out);
        }
        let mut builder = PklStringBuilder::default();
        builder.push_value(self);
        builder.push_value(other);
        builder.finish()
    }

    /// The value renderer's quoted form, still a lossless language string.
    pub(crate) fn quoted(&self) -> Self {
        let mut units = vec![u16::from(b'"')];
        for unit in self.encode_utf16() {
            let escaped = match unit {
                10 => Some(b'n'),
                13 => Some(b'r'),
                9 => Some(b't'),
                92 => Some(b'\\'),
                34 => Some(b'"'),
                _ => None,
            };
            if let Some(escaped) = escaped {
                units.extend([u16::from(b'\\'), u16::from(escaped)]);
            } else {
                units.push(unit);
            }
        }
        units.push(u16::from(b'"'));
        Self::from_utf16(units)
    }

    /// Match Java's UTF-8 writer, which replaces each unmatched surrogate with
    /// ASCII `?`. Call only when leaving the lossless language-value boundary.
    pub fn to_java_utf8(&self) -> String {
        match &self.0 {
            Repr::Inline { .. } | Repr::Utf8(_) => self.0.as_str().expect("valid UTF-8").to_owned(),
            Repr::Utf16(units) => char::decode_utf16(units.iter().copied())
                .map(|unit| unit.unwrap_or('?'))
                .collect(),
        }
    }
}

impl Default for PklString {
    #[inline]
    fn default() -> Self {
        Self(Repr::empty_inline(), crate::value_identity::Token::fresh())
    }
}

impl From<&PklString> for PklString {
    fn from(text: &PklString) -> Self {
        text.clone()
    }
}

impl From<&String> for PklString {
    fn from(text: &String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<&Arc<str>> for PklString {
    fn from(text: &Arc<str>) -> Self {
        Self::from(text.clone())
    }
}

impl From<&str> for PklString {
    #[inline]
    fn from(text: &str) -> Self {
        Self(Repr::from_str(text), crate::value_identity::Token::fresh())
    }
}

impl From<String> for PklString {
    #[inline]
    fn from(text: String) -> Self {
        if text.len() <= INLINE_CAP {
            Self(Repr::from_str(&text), crate::value_identity::Token::fresh())
        } else {
            Self(
                Repr::Utf8(text.into()),
                crate::value_identity::Token::fresh(),
            )
        }
    }
}

impl From<Arc<str>> for PklString {
    #[inline]
    fn from(text: Arc<str>) -> Self {
        if text.len() <= INLINE_CAP {
            Self(Repr::from_str(&text), crate::value_identity::Token::fresh())
        } else {
            Self(Repr::Utf8(text), crate::value_identity::Token::fresh())
        }
    }
}

impl Ord for PklString {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        if let (Some(ab), Some(bb)) = (self.0.as_utf8_bytes(), other.0.as_utf8_bytes()) {
            if std::ptr::eq(ab.as_ptr(), bb.as_ptr()) && ab.len() == bb.len() {
                return Ordering::Equal;
            }
            let min_len = ab.len().min(bb.len());
            let mut i = 0;
            while i + 8 <= min_len && ab[i..i + 8] == bb[i..i + 8] {
                i += 8;
            }
            while i < min_len && ab[i] == bb[i] {
                i += 1;
            }
            if i == min_len {
                return ab.len().cmp(&bb.len());
            }
            if ab[i] < 0x80 && bb[i] < 0x80 {
                return ab[i].cmp(&bb[i]);
            }
            while i > 0 && (ab[i] & 0xc0) == 0x80 {
                i -= 1;
            }
            let a = self.0.as_str().expect("valid UTF-8");
            let b = other.0.as_str().expect("valid UTF-8");
            return a[i..].encode_utf16().cmp(b[i..].encode_utf16());
        }
        self.encode_utf16().cmp(other.encode_utf16())
    }
}

impl PartialOrd for PklString {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// Display is an explicit Java UTF-8 convenience boundary. Canonical diagnostic
// and language-value composition uses PklStringBuilder::push_value instead.
impl fmt::Display for PklString {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str(&self.to_java_utf8())
    }
}

impl fmt::Debug for PklString {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(text) = self.as_str() {
            return fmt::Debug::fmt(text, output);
        }
        output.write_str("\"")?;
        for point in char::decode_utf16(self.encode_utf16()) {
            match point {
                Ok('\'') => output.write_str("'")?,
                Ok(ch) => write!(output, "{}", ch.escape_debug())?,
                Err(unit) => write!(output, "\\u{{{:x}}}", unit.unpaired_surrogate())?,
            }
        }
        output.write_str("\"")
    }
}

#[derive(Clone)]
enum Units<'a> {
    Utf8(std::str::EncodeUtf16<'a>),
    Utf16(std::iter::Copied<std::slice::Iter<'a, u16>>),
}

impl Iterator for Units<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        match self {
            Self::Utf8(units) => units.next(),
            Self::Utf16(units) => units.next(),
        }
    }
}

#[derive(Default)]
pub(crate) struct PklStringBuilder {
    text: String,
    units: Option<Vec<u16>>,
}

impl PklStringBuilder {
    pub(crate) fn is_empty(&self) -> bool {
        self.units
            .as_ref()
            .map_or(self.text.is_empty(), Vec::is_empty)
    }

    pub(crate) fn len_bytes_approx(&self) -> usize {
        self.units
            .as_ref()
            .map_or(self.text.len(), |units| units.len().saturating_mul(2))
    }

    #[inline]
    pub(crate) fn utf8_mut(&mut self) -> Option<&mut String> {
        self.units.is_none().then_some(&mut self.text)
    }

    pub(crate) fn push_str(&mut self, text: &str) {
        match &mut self.units {
            Some(units) => units.extend(text.encode_utf16()),
            None => self.text.push_str(text),
        }
    }

    pub(crate) fn push(&mut self, character: char) {
        self.push_str(character.encode_utf8(&mut [0; 4]));
    }

    /// Append one authored Java char without passing through a UTF-8 writer.
    pub(crate) fn push_unit(&mut self, unit: u16) {
        let units = self.units.get_or_insert_with(|| {
            let units = self.text.encode_utf16().collect();
            self.text.clear();
            units
        });
        units.push(unit);
    }

    pub(crate) fn push_value(&mut self, value: &PklString) {
        if let Some(text) = value.as_str() {
            self.push_str(text);
        } else {
            let units = self.units.get_or_insert_with(|| {
                let units = self.text.encode_utf16().collect();
                self.text.clear();
                units
            });
            units.extend(value.encode_utf16());
        }
    }

    pub(crate) fn finish(self) -> PklString {
        match self.units {
            Some(units) => PklString::from_utf16(units),
            None => self.text.into(),
        }
    }
}

// Formatting fixed UTF-8 labels and numbers is safe. Language values must use
// push_value so formatting never invokes their byte-oriented Display boundary.
impl fmt::Write for PklStringBuilder {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.push_str(text);
        Ok(())
    }
}

impl PartialEq<str> for PklString {
    #[inline]
    fn eq(&self, other: &str) -> bool {
        // Canonical invariant: `Repr::Utf16` always contains at least one
        // unmatched surrogate, whereas a valid Rust `&str` never does.
        match &self.0 {
            Repr::Inline { len, bytes } => bytes[..usize::from(*len)] == *other.as_bytes(),
            Repr::Utf8(text) => text.as_bytes() == other.as_bytes(),
            Repr::Utf16(_) => false,
        }
    }
}
impl PartialEq<&str> for PklString {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}
impl PartialEq<String> for PklString {
    #[inline]
    fn eq(&self, other: &String) -> bool {
        self == other.as_str()
    }
}
impl PklString {
    #[inline]
    pub fn starts_with(&self, prefix: &str) -> bool {
        if let Some(bytes) = self.0.as_utf8_bytes() {
            return bytes.starts_with(prefix.as_bytes());
        }
        let mut units = self.encode_utf16();
        prefix.encode_utf16().all(|unit| units.next() == Some(unit))
    }
    #[inline]
    pub fn ends_with(&self, suffix: &str) -> bool {
        if let Some(bytes) = self.0.as_utf8_bytes() {
            return bytes.ends_with(suffix.as_bytes());
        }
        self.encode_utf16()
            .collect::<Vec<_>>()
            .ends_with(&suffix.encode_utf16().collect::<Vec<_>>())
    }
    #[inline]
    pub fn contains(&self, needle: &str) -> bool {
        if let Some(text) = self.0.as_str() {
            return text.contains(needle);
        }
        let needle: Vec<_> = needle.encode_utf16().collect();
        needle.is_empty()
            || self
                .encode_utf16()
                .collect::<Vec<_>>()
                .windows(needle.len())
                .any(|window| window == needle)
    }
    pub(crate) fn push_str(&mut self, suffix: &str) {
        *self = self.concat(&suffix.into());
    }
}

#[cfg(test)]
mod string_properties_tests;
