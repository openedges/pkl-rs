//! Language Regex carrier and immutable RegexMatch factory data.
//! Pkl and the M1 adapters use the same checked raw UTF-16 backend. Pkl's Uu
//! flags and M1's historical u flags remain separate protocol inputs.
use crate::java_regex::{
    CompileErrorKind, Limits, MatchError, MatchRanges, OwnedMatcher, Utf16Regex,
};
use crate::pkl_string::PklString;
use crate::value_identity::Token;
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};

const MAX_CACHED_REGEX_ENTRIES: usize = 256;
const MAX_CACHED_REGEX_PATTERN_BYTES: usize = 4096;

type CompiledRegexCache = Mutex<Vec<(PklString, Arc<Utf16Regex>)>>;

fn compiled_regex_cache() -> &'static CompiledRegexCache {
    static CACHE: OnceLock<CompiledRegexCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn valid_pattern_cache() -> &'static Mutex<Vec<(PklString, bool)>> {
    static CACHE: OnceLock<Mutex<Vec<(PklString, bool)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

#[derive(Clone, Debug)]
pub(crate) enum RegexError {
    Syntax(PklString),
    Unsupported(PklString),
    Execution(MatchError),
    InvalidBackendRange,
}
#[derive(Clone, Copy, Debug)]
pub(crate) enum StringPredicate {
    Contains,
    Matches,
    StartsWith,
    EndsWith,
}
#[derive(Debug)]
struct Compiled {
    pattern: PklString,
    regex: Arc<Utf16Regex>,
    ends_with: std::sync::OnceLock<Result<Utf16Regex, RegexError>>,
    reference: Token,
}
#[derive(Clone, Debug)]
pub struct PklRegex(Arc<Compiled>);
impl PklRegex {
    pub(crate) fn compile(pattern: PklString) -> Result<Self, RegexError> {
        let cacheable = pattern
            .as_str()
            .is_some_and(|s| s.len() <= MAX_CACHED_REGEX_PATTERN_BYTES);
        if cacheable
            && let Ok(mut cache) = compiled_regex_cache().lock()
            && let Some(pos) = cache.iter().rposition(|(k, _)| *k == pattern)
        {
            let last = cache.len() - 1;
            if pos != last {
                let entry = cache.remove(pos);
                cache.push(entry);
            }
            let regex = Arc::clone(&cache[last].1);
            return Ok(Self(Arc::new(Compiled {
                pattern,
                regex,
                ends_with: std::sync::OnceLock::new(),
                reference: Token::fresh(),
            })));
        }
        let units = pattern.encode_utf16().collect::<Vec<_>>();
        let regex =
            Arc::new(crate::regex::compile_utf16(&units, "Uu").map_err(
                |error| match error.kind {
                    CompileErrorKind::Syntax => RegexError::Syntax(error.message),
                    CompileErrorKind::Unsupported | CompileErrorKind::NestingBudgetExceeded => {
                        RegexError::Unsupported(error.message)
                    }
                },
            )?);
        if cacheable
            && let Ok(mut cache) = compiled_regex_cache().lock()
            && !cache.iter().any(|(k, _)| *k == pattern)
        {
            if cache.len() >= MAX_CACHED_REGEX_ENTRIES {
                cache.remove(0);
            }
            cache.push((pattern.clone(), Arc::clone(&regex)));
        }
        Ok(Self(Arc::new(Compiled {
            pattern,
            regex,
            ends_with: std::sync::OnceLock::new(),
            reference: Token::fresh(),
        })))
    }
    pub(crate) fn is_valid_pattern(pattern: &PklString) -> Result<bool, RegexError> {
        let cacheable = pattern
            .as_str()
            .is_some_and(|s| s.len() <= MAX_CACHED_REGEX_PATTERN_BYTES);
        if cacheable
            && let Ok(mut cache) = valid_pattern_cache().lock()
            && let Some(pos) = cache.iter().rposition(|(k, _)| k == pattern)
        {
            let last = cache.len() - 1;
            if pos != last {
                let entry = cache.remove(pos);
                cache.push(entry);
            }
            return Ok(cache[last].1);
        }
        let units = pattern.encode_utf16().collect::<Vec<_>>();
        let valid = match crate::regex::compile_utf16(&units, "u") {
            Ok(_) => true,
            Err(error) => match error.kind {
                CompileErrorKind::Syntax => false,
                CompileErrorKind::Unsupported | CompileErrorKind::NestingBudgetExceeded => {
                    return Err(RegexError::Unsupported(error.message));
                }
            },
        };
        if cacheable
            && let Ok(mut cache) = valid_pattern_cache().lock()
            && !cache.iter().any(|(k, _)| k == pattern)
        {
            if cache.len() >= MAX_CACHED_REGEX_ENTRIES {
                cache.remove(0);
            }
            cache.push((pattern.clone(), valid));
        }
        Ok(valid)
    }
    pub(crate) fn literal(pattern: PklString, unicode_case: bool) -> Self {
        let units = pattern.encode_utf16().collect::<Vec<_>>();
        let regex = Arc::new(Utf16Regex::literal(&units, unicode_case));
        Self(Arc::new(Compiled {
            pattern,
            regex,
            ends_with: std::sync::OnceLock::new(),
            reference: Token::fresh(),
        }))
    }
    pub(crate) fn cursor(&self, input: &PklString) -> RegexCursor {
        let text = MatchText::new(input);
        RegexCursor {
            matcher: OwnedMatcher::new(self.0.regex.clone(), text.units.clone(), Limits::default()),
            text,
            pattern: self.pattern().clone(),
        }
    }
    pub(crate) fn pattern(&self) -> &PklString {
        &self.0.pattern
    }
    pub(crate) fn group_count(&self) -> usize {
        self.0.regex.group_count()
    }
    pub(crate) fn reference(&self) -> Token {
        self.0.reference
    }
    pub(crate) fn java_hash(&self) -> i32 {
        self.pattern()
            .encode_utf16()
            .fold(0i32, |h, u| h.wrapping_mul(31).wrapping_add(i32::from(u)))
    }
    pub(crate) fn string_predicate(
        &self,
        input: &PklString,
        operation: StringPredicate,
    ) -> Result<bool, RegexError> {
        let units = input.encode_utf16().collect::<Vec<_>>();
        let limits = Limits::default();
        match operation {
            StringPredicate::Contains => self
                .0
                .regex
                .find(&units, limits)
                .map(|m| m.is_some())
                .map_err(RegexError::Execution),
            StringPredicate::Matches => self
                .0
                .regex
                .captures_entire(&units, limits)
                .map(|m| m.is_some())
                .map_err(RegexError::Execution),
            StringPredicate::StartsWith => self
                .0
                .regex
                .looking_at(&units, limits)
                .map(|m| m.is_some())
                .map_err(RegexError::Execution),
            StringPredicate::EndsWith => {
                // Pkl 0.33.0 (`StringNodes.endsWith`, #1880 / #1884): compile
                // `"(?:" + pattern + suffix` (with `\\E` fallback on unclosed group
                // from an unmatched `\\Q`) and run `find()` so overlapping matches
                // and reluctant quantifiers anchor at `\\z`.
                let compiled = self.0.ends_with.get_or_init(|| {
                    let source = self.0.regex.source();
                    let suffix: &[u16] = if self.0.regex.comments_enabled() {
                        &[b'\n' as u16, b')' as u16, b'\\' as u16, b'z' as u16]
                    } else {
                        &[b')' as u16, b'\\' as u16, b'z' as u16]
                    };
                    let mut wrapped = Vec::with_capacity(3 + source.len() + suffix.len());
                    wrapped.extend_from_slice(&[b'(' as u16, b'?' as u16, b':' as u16]);
                    wrapped.extend_from_slice(source);
                    wrapped.extend_from_slice(suffix);
                    match crate::regex::compile_utf16(&wrapped, "Uu") {
                        Ok(regex) => Ok(regex),
                        Err(error)
                            if error.kind == CompileErrorKind::Syntax
                                && error.message.to_java_utf8().contains("Unclosed group") =>
                        {
                            let mut quoted =
                                Vec::with_capacity(3 + source.len() + 2 + suffix.len());
                            quoted.extend_from_slice(&[b'(' as u16, b'?' as u16, b':' as u16]);
                            quoted.extend_from_slice(source);
                            quoted.extend_from_slice(&[b'\\' as u16, b'E' as u16]);
                            quoted.extend_from_slice(suffix);
                            crate::regex::compile_utf16(&quoted, "Uu").map_err(|e| match e.kind {
                                CompileErrorKind::Syntax => RegexError::Syntax(e.message),
                                CompileErrorKind::Unsupported
                                | CompileErrorKind::NestingBudgetExceeded => {
                                    RegexError::Unsupported(e.message)
                                }
                            })
                        }
                        Err(error) => Err(match error.kind {
                            CompileErrorKind::Syntax => RegexError::Syntax(error.message),
                            CompileErrorKind::Unsupported
                            | CompileErrorKind::NestingBudgetExceeded => {
                                RegexError::Unsupported(error.message)
                            }
                        }),
                    }
                });
                let ends_with_regex = compiled.as_ref().map_err(Clone::clone)?;
                ends_with_regex
                    .find(&units, limits)
                    .map(|m| m.is_some())
                    .map_err(RegexError::Execution)
            }
        }
    }
    /// String indices count code points in the raw prefix; RegexMatch offsets
    /// themselves remain UTF-16 units, including a position inside a pair.
    pub(crate) fn find_index(
        &self,
        input: &PklString,
        last: bool,
    ) -> Result<Option<usize>, RegexError> {
        let units = input.encode_utf16().collect::<Vec<_>>();
        let mut matcher = self.0.regex.matcher(&units, Limits::default());
        let mut start = None;
        while let Some(m) = matcher.find().map_err(RegexError::Execution)? {
            if m.start > units.len() {
                return Err(RegexError::InvalidBackendRange);
            }
            start = Some(m.start);
            if !last {
                break;
            }
        }
        Ok(start.map(|p| PklString::from_utf16(units[..p].to_vec()).code_point_len()))
    }
    pub(crate) fn find_matches_in(
        &self,
        input: &PklString,
    ) -> Result<Vec<RegexMatchData>, RegexError> {
        let text = MatchText::new(input);
        let mut matcher = self.0.regex.matcher(&text.units, Limits::default());
        let mut results = Vec::new();
        while let Some(m) = matcher.find().map_err(RegexError::Execution)? {
            results.push(text.snapshot(m, self.group_count())?);
        }
        Ok(results)
    }
    pub(crate) fn match_entire(
        &self,
        input: &PklString,
    ) -> Result<Option<RegexMatchData>, RegexError> {
        let text = MatchText::new(input);
        self.0
            .regex
            .captures_entire(&text.units, Limits::default())
            .map_err(RegexError::Execution)?
            .map(|m| text.snapshot(m, self.group_count()))
            .transpose()
    }
}
/// Exact generated BaseNodesFactory.RegexNodeGen cache transition. Compilation
/// failure below the three-pattern limit does not publish an entry; a miss at
/// the limit disables caching before attempting the generic compilation.
#[derive(Clone, Default)]
pub(crate) struct ConstructorCache {
    patterns: Vec<PklRegex>,
    generic: bool,
}
impl ConstructorCache {
    pub(crate) fn compile(&mut self, pattern: PklString) -> Result<PklRegex, RegexError> {
        if !self.generic {
            if let Some(cached) = self
                .patterns
                .iter()
                .find(|cached| cached.pattern() == &pattern)
            {
                return Ok(cached.clone());
            }
            if self.patterns.len() < 3 {
                let compiled = PklRegex::compile(pattern)?;
                self.patterns.push(compiled.clone());
                return Ok(compiled);
            }
            self.patterns.clear();
            self.generic = true;
        }
        PklRegex::compile(pattern)
    }
}

impl PartialEq for PklRegex {
    fn eq(&self, other: &Self) -> bool {
        self.pattern() == other.pattern()
    }
}
impl Eq for PklRegex {}

struct MatchText {
    units: Arc<[u16]>,
}
impl MatchText {
    fn new(text: &PklString) -> Self {
        Self {
            units: text.encode_utf16().collect(),
        }
    }
    fn range(&self, start: usize, end: usize) -> Result<Range<usize>, RegexError> {
        if start <= end && end <= self.units.len() {
            Ok(start..end)
        } else {
            Err(RegexError::InvalidBackendRange)
        }
    }
    fn snapshot(
        &self,
        matched: MatchRanges,
        group_count: usize,
    ) -> Result<RegexMatchData, RegexError> {
        if matched.groups.len() != group_count + 1
            || matched.groups.first() != Some(&Some((matched.start, matched.end)))
        {
            return Err(RegexError::InvalidBackendRange);
        }
        let groups = matched
            .groups
            .into_iter()
            .map(|g| g.map(|(a, b)| self.range(a, b)).transpose())
            .collect::<Result<Vec<_>, _>>()?;
        Ok(RegexMatchData {
            result: Arc::new(MatchResult {
                units: self.units.clone(),
                groups: groups.into(),
            }),
            group: None,
        })
    }
}
#[derive(Debug)]
struct MatchResult {
    units: Arc<[u16]>,
    /// Index zero is the whole match; None means a non-participating group.
    groups: Arc<[Option<Range<usize>>]>,
}

/// Immutable, heap-edge-free extra storage for an ordinary typed RegexMatch.
/// Factory properties must read their declaration owner's storage so inherited
/// properties on an amendment retain the original result.
#[derive(Clone, Debug)]
pub struct RegexMatchData {
    result: Arc<MatchResult>,
    /// None is a main match; Some(0) is its distinct group-zero match.
    group: Option<usize>,
}

impl RegexMatchData {
    fn range(&self) -> &Range<usize> {
        self.result.groups[self.group.unwrap_or(0)]
            .as_ref()
            .expect("factory creates only participating matches")
    }

    pub(crate) fn value(&self) -> PklString {
        PklString::from_utf16(self.result.units[self.range().clone()].to_vec())
    }

    pub(crate) fn start(&self) -> usize {
        self.range().start
    }

    pub(crate) fn end(&self) -> usize {
        self.range().end
    }

    /// The VM lazily publishes these in its usual cached strict List factory.
    /// Group matches have no children; unmatched groups become language null.
    pub(crate) fn groups(&self) -> impl Iterator<Item = Option<Self>> + '_ {
        let count = if self.group.is_none() {
            self.result.groups.len()
        } else {
            0
        };
        (0..count).map(|index| {
            self.result.groups[index].as_ref().map(|_| Self {
                result: self.result.clone(),
                group: Some(index),
            })
        })
    }
}

/// Safe owned match state across an arbitrary Host-suspended mapper call.
/// Capture payloads are immutable UTF-16 data; VM values are rooted by Run.
pub(crate) struct RegexCursor {
    matcher: OwnedMatcher,
    text: MatchText,
    pattern: PklString,
}
impl RegexCursor {
    pub(crate) fn pattern(&self) -> &PklString {
        &self.pattern
    }
    pub(crate) fn input(&self) -> &[u16] {
        &self.text.units
    }
    pub(crate) fn find(&mut self) -> Result<Option<RegexMatchData>, RegexError> {
        self.matcher
            .find()
            .map_err(RegexError::Execution)?
            .map(|m| self.text.snapshot(m, self.matcher.regex().group_count()))
            .transpose()
    }
    /// Pkl 0.33.0 (`StringNodes.findLast`, #1908): reset the matcher to the
    /// last match's start offset without setting an opaque region, so
    /// lookbehind / lookahead assertions see surrounding input characters.
    pub(crate) fn last_region(&mut self) -> Result<Option<RegexMatchData>, RegexError> {
        let mut last = None;
        while let Some(m) = self.matcher.find().map_err(RegexError::Execution)? {
            last = Some(m.start);
        }
        let Some(start) = last else {
            return Ok(None);
        };
        self.matcher
            .find_from(start)
            .map_err(RegexError::Execution)?
            .map(|m| self.text.snapshot(m, self.matcher.regex().group_count()))
            .transpose()
    }
    pub(crate) fn expand(
        &self,
        matched: &RegexMatchData,
        replacement: &PklString,
    ) -> Result<Vec<u16>, String> {
        let ranges = MatchRanges {
            start: matched.start(),
            end: matched.end(),
            groups: matched
                .result
                .groups
                .iter()
                .map(|g| g.as_ref().map(|r| (r.start, r.end)))
                .collect(),
        };
        crate::regex::expand_replacement(
            &replacement.encode_utf16().collect::<Vec<_>>(),
            &ranges,
            self.matcher.regex(),
            &self.text.units,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructor_cache_publication_and_generic_transition_match_generated_node() {
        let mut cache = ConstructorCache::default();
        let a = cache.compile("a".into()).unwrap();
        assert!(cache.compile("[".into()).is_err());
        assert_eq!(
            a.reference(),
            cache.compile("a".into()).unwrap().reference()
        );
        cache.compile("b".into()).unwrap();
        cache.compile("c".into()).unwrap();
        assert_eq!(
            a.reference(),
            cache.compile("a".into()).unwrap().reference()
        );
        // A fourth distinct pattern disables the cache before compilation.
        assert!(cache.compile("[".into()).is_err());
        let a2 = cache.compile("a".into()).unwrap();
        assert_ne!(a.reference(), a2.reference());
        assert_ne!(
            a2.reference(),
            cache.compile("a".into()).unwrap().reference()
        );
        assert_eq!(a, a2);
        assert_eq!(a.java_hash(), a2.java_hash());
    }
}
