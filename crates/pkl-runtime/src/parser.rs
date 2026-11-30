//! Shared incremental parser, following the pinned Pkl 0.32 grammar.
use crate::diagnostic::{Diagnostic, DiagnosticKind, DiagnosticOrigin};
use crate::pkl_string::PklStringBuilder;
use crate::source::{SourceCharacter, SourceSlice, SourceText, Span};
use crate::syntax::{
    BinaryOp, DocComment, Expr, ExprKind, Member, Modifier, ModifierKind, Module,
    ModuleDeclaration, ModuleParent, ModuleParentKind, ObjectMember, Parameter, Type, TypeKind,
    TypeParameter, UnaryOp, Variance, modifier_flags,
};
use crate::value::PklString;

mod min_version;
mod string_lexer;
mod string_parser;
mod type_parser;
mod unicode_escape;
mod unicode_identifier;

pub(crate) use min_version::ModuleParseFailure;

#[cfg(test)]
mod shebang_contract;

#[cfg(test)]
mod quoted_identifier_contract;

#[cfg(test)]
mod lossless_source_contract;

#[cfg(test)]
mod min_version_contract;

fn identifier_contains(ranges: &[(u32, u32)], character: char) -> bool {
    use std::cmp::Ordering;
    let point = character as u32;
    ranges
        .binary_search_by(|&(start, end)| {
            if point < start {
                Ordering::Greater
            } else if point > end {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        })
        .is_ok()
}

#[inline]
fn is_ascii_identifier_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

#[inline]
fn is_ascii_identifier_part(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || b == b'_'
        || b == b'$'
        || matches!(b, 0x00..=0x08 | 0x0e..=0x1b | 0x7f)
}

#[inline]
pub(crate) fn is_identifier_start(character: char) -> bool {
    if character.is_ascii() {
        return is_ascii_identifier_start(character as u8);
    }
    identifier_contains(unicode_identifier::START_RANGES, character)
}

#[inline]
pub(crate) fn is_identifier_part(character: char) -> bool {
    if character.is_ascii() {
        return is_ascii_identifier_part(character as u8);
    }
    identifier_contains(unicode_identifier::PART_RANGES, character)
}

/// The pinned renderer uses code points here, unlike the UTF-16 lexer.
pub(crate) fn is_regular_identifier(name: &str) -> bool {
    if name == "_" || is_keyword(name) {
        return false;
    }
    let mut characters = name.chars();
    characters.next().is_some_and(|character| {
        if character.is_ascii() {
            is_ascii_identifier_start(character as u8)
        } else {
            identifier_contains(unicode_identifier::REGULAR_START_RANGES, character)
        }
    }) && characters.all(|character| {
        if character.is_ascii() {
            is_ascii_identifier_part(character as u8)
        } else {
            identifier_contains(unicode_identifier::REGULAR_PART_RANGES, character)
        }
    })
}

fn is_keyword(name: &str) -> bool {
    matches!(
        name,
        "abstract"
            | "amends"
            | "as"
            | "class"
            | "const"
            | "else"
            | "extends"
            | "external"
            | "false"
            | "fixed"
            | "for"
            | "function"
            | "hidden"
            | "if"
            | "import"
            | "in"
            | "is"
            | "let"
            | "local"
            | "module"
            | "new"
            | "nothing"
            | "null"
            | "open"
            | "out"
            | "outer"
            | "read"
            | "read?"
            | "super"
            | "this"
            | "throw"
            | "trace"
            | "true"
            | "typealias"
            | "unknown"
            | "when"
            | "protected"
            | "override"
            | "record"
            | "delete"
            | "case"
            | "switch"
            | "vararg"
    )
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Name,
    Int,
    Float,
    QuotedName(PklString),
    Operator(&'static str),
    String(crate::value::PklString),
    StringTemplate(Vec<StringPart>),
    StringError(Box<Diagnostic>),
    DocComment,
    LineComment,
    BlockComment,
    Shebang,
    StringStart(char),
    Symbol(char),
    Eof,
}

#[derive(Clone, Debug, PartialEq)]
enum StringPart {
    Text(PklString),
    Escape(crate::value::PklString),
    Value(crate::value::PklString),
    Unicode,
    Newline,
    Continuation,
    Expression(Span, Span),
}

#[derive(Clone, Debug)]
struct Token {
    kind: Kind,
    span: Span,
}

#[derive(Clone)]
struct Lexer<'a> {
    source: SourceSlice<'a>,
    cursor: usize,
    string_errors: string_lexer::StringErrors,
    skip_doc_comments: bool,
}

impl Lexer<'_> {
    fn next_token(&mut self, string_start_only: bool) -> Result<Token, Diagnostic> {
        self.next_with_comments(string_start_only, false)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn lex_quoted_identifier(&mut self) -> Result<Kind, Diagnostic> {
        let begin = self.cursor;
        while self
            .peek_character()
            .is_some_and(|ch| !matches!(ch, SourceCharacter::Scalar('`' | '\n' | '\r')))
        {
            self.advance_character();
        }
        let end = self.cursor;
        if let Some(terminator @ ('\n' | '\r')) = self.peek() {
            // lexQuotedIdentifier reports its unconsumed lookahead.
            return Err(Diagnostic::language(
                DiagnosticOrigin::Lexer,
                DiagnosticKind::Syntax,
                Span::new(end, end + terminator.len_utf8()),
                format!("Unexpected character `{terminator}`. Did you mean `backquote`?"),
            ));
        }
        if self.peek_character().is_none() {
            // Java unexpectedChar(EOF) points at the last UTF-16 unit,
            // with zero length. Keep a valid UTF-8 anchor and separately
            // retain an inside-surrogate column when the last scalar is
            // supplementary; never invent a UTF-8 continuation boundary.
            let (anchor, last) = self
                .source
                .range(..end)
                .characters()
                .next_back()
                .expect("quoted identifier begins before EOF");
            return Err(Diagnostic::language(
                DiagnosticOrigin::Lexer,
                DiagnosticKind::Syntax,
                Span::new(anchor, anchor),
                "Unexpected character `EOF`. Did you mean `backquote`?",
            )
            .with_highlight_offset_utf16(last.len_utf16() - 1));
        }
        self.advance(); // Closing backquote; quoted names have no escapes.
        Ok(Kind::QuotedName(
            self.source.range(begin..end).to_pkl_string(),
        ))
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn lex_string_token(
        &mut self,
        start: usize,
        ch: char,
        string_start_only: bool,
    ) -> Result<Kind, Diagnostic> {
        if let Some((end, error)) = self.cached_string_error(start) {
            self.cursor = end;
            let has_opener =
                ch == '"' || self.source.range(start..).bytes().find(|&b| b != b'#') == Some(b'"');
            if !string_start_only
                && has_opener
                && error.provenance.disposition
                    != crate::diagnostic::FailureDisposition::LimitExceeded
            {
                Ok(Kind::StringError(Box::new(error)))
            } else {
                Err(error)
            }
        } else if string_start_only {
            Ok(Kind::StringStart(ch))
        } else {
            self.string(start, ch)
        }
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn lex_invalid_token_char(
        &self,
        start: usize,
        ch: char,
        character: SourceCharacter,
    ) -> Diagnostic {
        if !ch.is_ascii() {
            return self.invalid_identifier(start, character);
        }
        if ch == '&' || ch == '~' {
            return self.unexpected_unicode_character(
                &ch.to_string(),
                if ch == '&' { "&&" } else { "~/" },
            );
        }
        Diagnostic::language(
            DiagnosticOrigin::Lexer,
            DiagnosticKind::Syntax,
            Span::new(start, self.cursor),
            format!("Invalid identifier `{ch}`."),
        )
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn next_with_comments(
        &mut self,
        string_start_only: bool,
        comments: bool,
    ) -> Result<Token, Diagnostic> {
        let bytes = self.source.as_bytes();
        loop {
            while let Some(&b) = bytes.get(self.cursor) {
                if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c) {
                    self.cursor += 1;
                } else {
                    break;
                }
            }
            if bytes.get(self.cursor..self.cursor + 2) == Some(b"//") {
                let start = self.cursor;
                let doc = !self.skip_doc_comments && bytes.get(start..start + 3) == Some(b"///");
                match bytes[self.cursor..]
                    .iter()
                    .position(|&b| b == b'\n' || b == b'\r')
                {
                    Some(offset) => self.cursor += offset,
                    None => self.cursor = self.source.len_bytes(),
                }
                if doc || (comments && !self.skip_doc_comments) {
                    return Ok(Token {
                        kind: if doc {
                            Kind::DocComment
                        } else {
                            Kind::LineComment
                        },
                        span: Span::new(start, self.cursor),
                    });
                }
            } else if bytes.get(self.cursor..self.cursor + 2) == Some(b"/*") {
                let start = self.cursor;
                self.cursor += 2;
                let Some(end) = self.source.range(self.cursor..).find("*/") else {
                    self.cursor = self.source.len_bytes();
                    return Err(Diagnostic::language(
                        DiagnosticOrigin::Lexer,
                        DiagnosticKind::Syntax,
                        Span::new(self.cursor, self.cursor),
                        "Unexpected end of file.",
                    ));
                };
                self.cursor += end + 2;
                if comments {
                    return Ok(Token {
                        kind: Kind::BlockComment,
                        span: Span::new(start, self.cursor),
                    });
                }
            } else {
                break;
            }
        }
        let start = self.cursor;
        let Some(character) = self.advance_character() else {
            return Ok(Token {
                kind: Kind::Eof,
                span: Span::new(start, start),
            });
        };
        let ch = match character {
            SourceCharacter::Scalar(ch) => ch,
            SourceCharacter::Surrogate(_) => return Err(self.invalid_identifier(start, character)),
        };
        let kind = if ch == '`' {
            self.lex_quoted_identifier()?
        } else if is_identifier_start(ch) {
            while let Some(&b) = bytes.get(self.cursor) {
                if b < 0x80 {
                    if is_ascii_identifier_part(b) {
                        self.cursor += 1;
                    } else {
                        break;
                    }
                } else if self.peek().is_some_and(is_identifier_part) {
                    self.advance();
                } else {
                    break;
                }
            }
            // The pinned lexer makes `read?` one keyword only when adjacent.
            // A quoted name or a separated `?` retains its ordinary grammar.
            if self.cursor - start == 4
                && bytes.get(start..self.cursor) == Some(b"read")
                && bytes.get(self.cursor) == Some(&b'?')
            {
                self.cursor += 1;
            }
            Kind::Name
        } else if ch.is_ascii_digit()
            || (ch == '.' && self.peek().is_some_and(|ch| ch.is_ascii_digit()))
        {
            self.number(start, ch)?
        } else if ch == '#' && self.peek() == Some('!') {
            // SHEBANG is a grammar token, not a comment: only parseModule
            // consumes a leading occurrence. Retain later occurrences so the
            // ordinary declaration/expression error owns the complete span.
            while self
                .peek_character()
                .is_some_and(|ch| !matches!(ch, SourceCharacter::Scalar('\n' | '\r')))
            {
                self.advance_character();
            }
            Kind::Shebang
        } else if ch == '"' || ch == '#' {
            self.lex_string_token(start, ch, string_start_only)?
        } else if let Some(operator) = match ch {
            '.' if bytes.get(start..start + 4) == Some(b"...?") => Some("...?"),
            '.' if bytes.get(start..start + 3) == Some(b"...") => Some("..."),
            '[' if bytes.get(start + 1) == Some(&b'[') => Some("[["),
            '*' if bytes.get(start + 1) == Some(&b'*') => Some("**"),
            '~' if bytes.get(start + 1) == Some(&b'/') => Some("~/"),
            '=' if bytes.get(start + 1) == Some(&b'=') => Some("=="),
            '!' if bytes.get(start + 1) == Some(&b'=') => Some("!="),
            '!' if bytes.get(start + 1) == Some(&b'!') => Some("!!"),
            '<' if bytes.get(start + 1) == Some(&b'=') => Some("<="),
            '>' if bytes.get(start + 1) == Some(&b'=') => Some(">="),
            '&' if bytes.get(start + 1) == Some(&b'&') => Some("&&"),
            '|' if bytes.get(start + 1) == Some(&b'|') => Some("||"),
            '|' if bytes.get(start + 1) == Some(&b'>') => Some("|>"),
            '?' if bytes.get(start + 1) == Some(&b'?') => Some("??"),
            '?' if bytes.get(start + 1) == Some(&b'.') => Some("?."),
            '-' if bytes.get(start + 1) == Some(&b'>') => Some("->"),
            _ => None,
        } {
            self.cursor = start + operator.len();
            Kind::Operator(operator)
        } else if matches!(
            ch,
            '=' | '('
                | ')'
                | '{'
                | '}'
                | ';'
                | '.'
                | ','
                | '+'
                | '-'
                | '*'
                | '/'
                | '%'
                | '<'
                | '>'
                | '!'
                | ':'
                | '?'
                | '|'
                | '['
                | ']'
                | '@'
        ) {
            Kind::Symbol(ch)
        } else {
            return Err(self.lex_invalid_token_char(start, ch, character));
        };
        Ok(Token {
            kind,
            span: Span::new(start, self.cursor),
        })
    }

    fn numeric_separator(&self, offset: usize) -> Diagnostic {
        Diagnostic::language(
            DiagnosticOrigin::Lexer,
            DiagnosticKind::Syntax,
            Span::new(offset, offset + 1),
            "Unexpected separator character.\n\nThe separator character (`_`) cannot follow `0x`, `0b`, `.`, `e`, or 'E' in a number literal.",
        )
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn number(&mut self, start: usize, first: char) -> Result<Kind, Diagnostic> {
        if first == '0' {
            let radix = match self.peek() {
                Some('x' | 'X') => Some(16),
                Some('o' | 'O') => Some(8),
                Some('b' | 'B') => Some(2),
                _ => None,
            };
            if let Some(radix) = radix {
                self.advance();
                if self.peek() == Some('_') {
                    return Err(self.numeric_separator(self.cursor));
                }
                if !self.peek().is_some_and(|ch| ch.is_digit(radix)) {
                    return Err(Diagnostic::language(
                        DiagnosticOrigin::Lexer,
                        DiagnosticKind::Syntax,
                        Span::new(start, self.cursor),
                        "Expected digits after numeric base prefix.",
                    ));
                }
                while self
                    .peek()
                    .is_some_and(|ch| ch.is_digit(radix) || ch == '_')
                {
                    self.advance();
                }
                return Ok(Kind::Int);
            }
        }
        while self
            .peek()
            .is_some_and(|ch| ch.is_ascii_digit() || ch == '_')
        {
            self.advance();
        }
        let mut float = first == '.';
        if !float && self.peek() == Some('.') {
            let next = self
                .source
                .range(self.cursor + 1..)
                .first()
                .and_then(SourceCharacter::scalar);
            if next == Some('_') {
                return Err(self.numeric_separator(self.cursor + 1));
            }
            if next.is_some_and(|ch| ch.is_ascii_digit()) {
                float = true;
                self.advance();
                while self
                    .peek()
                    .is_some_and(|ch| ch.is_ascii_digit() || ch == '_')
                {
                    self.advance();
                }
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            float = true;
            self.advance();
            if matches!(self.peek(), Some('+' | '-')) {
                self.advance();
            }
            if self.peek() == Some('_') {
                return Err(self.numeric_separator(self.cursor));
            }
            if !self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                return Err(Diagnostic::language(
                    DiagnosticOrigin::Lexer,
                    DiagnosticKind::Syntax,
                    Span::new(start, self.cursor),
                    "Expected exponent digits.",
                ));
            }
            while self
                .peek()
                .is_some_and(|ch| ch.is_ascii_digit() || ch == '_')
            {
                self.advance();
            }
        }
        Ok(if float { Kind::Float } else { Kind::Int })
    }

    #[inline]
    fn peek_character(&self) -> Option<SourceCharacter> {
        let bytes = self.source.as_bytes();
        if let Some(&b) = bytes.get(self.cursor)
            && b < 0x80
        {
            return Some(SourceCharacter::Scalar(b as char));
        }
        self.source.range(self.cursor..).first()
    }

    #[inline]
    fn advance_character(&mut self) -> Option<SourceCharacter> {
        let bytes = self.source.as_bytes();
        if let Some(&b) = bytes.get(self.cursor)
            && b < 0x80
        {
            self.cursor += 1;
            return Some(SourceCharacter::Scalar(b as char));
        }
        let ch = self.source.range(self.cursor..).first()?;
        self.cursor += ch.len_bytes();
        Some(ch)
    }

    // Scalar grammar lookahead. Callers which distinguish EOF from a lone
    // surrogate use peek_character; text/comment paths consume characters.
    #[inline]
    fn peek(&self) -> Option<char> {
        let bytes = self.source.as_bytes();
        if let Some(&b) = bytes.get(self.cursor)
            && b < 0x80
        {
            return Some(b as char);
        }
        self.peek_character().and_then(SourceCharacter::scalar)
    }

    #[inline]
    fn advance(&mut self) -> Option<char> {
        let bytes = self.source.as_bytes();
        if let Some(&b) = bytes.get(self.cursor)
            && b < 0x80
        {
            self.cursor += 1;
            return Some(b as char);
        }
        let ch = self.peek()?;
        self.cursor += ch.len_utf8();
        Some(ch)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn invalid_identifier(&self, start: usize, character: SourceCharacter) -> Diagnostic {
        let mut message = PklStringBuilder::default();
        message.push_str("Invalid identifier `");
        message.push_value(&PklString::from_utf16(vec![character.first_utf16()]));
        message.push_str("`.");
        let mut error = Diagnostic::language(
            DiagnosticOrigin::Lexer,
            DiagnosticKind::Syntax,
            Span::new(start, self.cursor),
            message.finish(),
        );
        error.highlight_length_utf16 = Some(1);
        error
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum MemberContext {
    Module,
    Class,
    Object,
}

struct ObjectBuild {
    start: usize,
    parameters: Vec<Parameter>,
    parent: Option<Expr>,
    ty: Option<Type>,
    members: Vec<ObjectMember>,
    postfix: bool,
}

struct PropertyHead {
    start: usize,
    name: PklString,
    name_span: Span,
    amendment_body_start: Option<usize>,
    local: bool,
    modifiers: Vec<Modifier>,
    ty: Option<Type>,
    method: Option<MethodHead>,
}

struct MethodHead {
    type_parameters: Vec<TypeParameter>,
    type_parameters_span: Option<Box<Span>>,
    parameters: Vec<Parameter>,
    return_type: Option<Type>,
    header_span: Span,
}

enum ObjectValue {
    Property(Box<PropertyHead>),
    Element(usize, Option<PklString>),
    Spread(usize, bool),
    Entry(usize, Box<Expr>, bool, bool, Option<PklString>),
}

enum ExpressionFrame {
    Group(usize),
    Throw(usize),
    Trace(usize),
    ReadResource(usize),
    ReadResourceGlob(usize),
    ReadResourceOrNull(usize),
    Unary(usize, UnaryOp),
    Binary(Expr, BinaryOp),
    Subscript(Expr),
    Arguments(Expr, Vec<Type>, Vec<Expr>),
    IfCondition(usize),
    IfThen(usize, Expr),
    IfElse(usize, Expr, Expr),
    LetValue(usize, PklString, Option<Type>),
    LetBody(usize, PklString, Option<Type>, Expr),
    Function(usize, Span, Vec<Parameter>),
    ObjectValue(Box<ObjectBuild>, ObjectValue),
    ObjectKey(Box<ObjectBuild>, usize, bool),
    WhenCondition(Box<ObjectBuild>, usize),
    WhenThen(Box<ObjectBuild>, usize, Expr),
    WhenElse(
        Box<ObjectBuild>,
        usize,
        Expr,
        Vec<ObjectMember>,
        Vec<Parameter>,
    ),
    ForIterable(Box<ObjectBuild>, usize, Vec<Parameter>),
    ForBody(Box<ObjectBuild>, usize, Vec<Parameter>, Expr),
}
struct ExpressionMachine {
    frames: Vec<(u8, Option<String>, ExpressionFrame)>,
    minimum: u8,
    current: Option<Expr>,
    object_build: Option<Box<ObjectBuild>>,
    object_root: bool,
    finish_expression: bool,
}

enum ExpressionFlow {
    Continue,
    Primary,
    TypeOperand { cast: bool },
    New { start: usize },
    Done,
}

#[derive(Clone, Copy, Default)]
struct TokenGap {
    semicolon: bool,
    newlines: usize,
}

const MAX_SPECULATIVE_TOKEN_COUNT: usize = 5_000_000;

#[derive(Clone)]
struct Parser<'a> {
    lexer: Lexer<'a>,
    token: Token,
    gap: TokenGap,
    depth: usize,
    previous_end: usize,
    expectation: Option<String>,
    expressions: usize,
    pending: Vec<Diagnostic>,
    member_path: Vec<PklString>,
    entry_counts: crate::heap::FastMap<PklString, usize>,
    entry_counts_undo: Option<Vec<(PklString, usize)>>,
    folded_integer_spans: std::collections::BTreeMap<Span, Span>,
    interpolation_spans: std::collections::BTreeMap<Span, Span>,
    skip_class_bodies: bool,
    type_arg_candidates: Option<Vec<usize>>,
    failed_type_arg_attempts: std::collections::BTreeSet<usize>,
    speculative_token_count: usize,
    pub(super) is_speculative_parse: bool,
}

impl<'a> Parser<'a> {
    fn read_token(
        lexer: &mut Lexer<'a>,
        string_start_only: bool,
        comments: bool,
    ) -> Result<(Token, TokenGap), Diagnostic> {
        let mut gap = TokenGap::default();
        loop {
            let start = lexer.cursor;
            // Surface comments here so only whitespace before each token
            // contributes newlines. LF inside a block comment is not an
            // inter-token newline in the pinned Java lexer; CR alone is not
            // counted either. The string scanner retains its raw token path.
            let token = lexer.next_with_comments(string_start_only, true)?;
            let newlines = if token.span.start == start {
                0
            } else {
                lexer.source.as_bytes()[start..token.span.start]
                    .iter()
                    .filter(|&&byte| byte == b'\n')
                    .count()
            };
            if comments {
                // forceNextComment skips semicolons but reports only the
                // final lexer's whitespace, unlike normal forceNext.
                gap.newlines = newlines;
            } else {
                gap.newlines += newlines;
            }
            match token.kind {
                Kind::Symbol(';') => gap.semicolon = true,
                Kind::LineComment | Kind::BlockComment if !comments => {}
                _ => return Ok((token, gap)),
            }
        }
    }

    fn new(source: impl Into<SourceSlice<'a>>) -> Result<Self, Diagnostic> {
        Self::new_with_options(source, false, false)
    }

    fn new_with_options(
        source: impl Into<SourceSlice<'a>>,
        skip_doc_comments: bool,
        skip_class_bodies: bool,
    ) -> Result<Self, Diagnostic> {
        let source = source.into();
        let mut lexer = Lexer {
            source,
            cursor: 0,
            string_errors: Default::default(),
            skip_doc_comments,
        };
        let (token, gap) = Self::read_token(&mut lexer, false, false)?;
        Ok(Self {
            lexer,
            token,
            gap,
            depth: 0,
            previous_end: 0,
            expectation: None,
            expressions: 0,
            pending: Vec::new(),
            member_path: Vec::new(),
            entry_counts: crate::heap::FastMap::default(),
            entry_counts_undo: None,
            folded_integer_spans: std::collections::BTreeMap::new(),
            interpolation_spans: std::collections::BTreeMap::new(),
            skip_class_bodies,
            type_arg_candidates: None,
            failed_type_arg_attempts: std::collections::BTreeSet::new(),
            speculative_token_count: 0,
            is_speculative_parse: false,
        })
    }

    fn interpolation_with_errors(
        source: SourceSlice<'a>,
        span: Span,
        string_errors: string_lexer::StringErrors,
    ) -> Result<Self, Diagnostic> {
        let mut lexer = Lexer {
            source: source.range(..(span.end + 1).min(source.len_bytes())),
            cursor: span.start,
            string_errors,
            skip_doc_comments: false,
        };
        let (token, gap) = Self::read_token(&mut lexer, false, false)?;
        Ok(Self {
            lexer,
            token,
            gap,
            depth: 0,
            previous_end: span.start,
            expectation: None,
            expressions: 0,
            pending: Vec::new(),
            member_path: Vec::new(),
            entry_counts: crate::heap::FastMap::default(),
            entry_counts_undo: None,
            folded_integer_spans: std::collections::BTreeMap::new(),
            interpolation_spans: std::collections::BTreeMap::new(),
            skip_class_bodies: false,
            type_arg_candidates: None,
            failed_type_arg_attempts: std::collections::BTreeSet::new(),
            speculative_token_count: 0,
            is_speculative_parse: false,
        })
    }

    fn advance(&mut self) -> Result<Token, Diagnostic> {
        if self.is_speculative_parse {
            if self.speculative_token_count > MAX_SPECULATIVE_TOKEN_COUNT {
                return Err(Diagnostic::language(
                    DiagnosticOrigin::Parser,
                    DiagnosticKind::Syntax,
                    self.token.span,
                    "Too much backtracking occurred during parsing.",
                ));
            }
            self.speculative_token_count += 1;
        }
        let (next, gap) = Self::read_token(&mut self.lexer, false, false)?;
        self.previous_end = self.token.span.end;
        self.gap = gap;
        Ok(std::mem::replace(&mut self.token, next))
    }

    fn is_symbol(&self, expected: char) -> bool {
        self.token.kind == Kind::Symbol(expected)
    }

    fn is_operator(&self, expected: &str) -> bool {
        matches!(self.token.kind, Kind::Operator(op) if op == expected)
    }

    fn same_line(&self) -> bool {
        !self.gap.semicolon && self.gap.newlines == 0
    }

    #[inline]
    fn slice_str(source: SourceSlice<'a>, span: Span) -> &'a str {
        source
            .range(span.start..span.end)
            .as_str()
            .expect("identifier or numeric scalar token")
    }

    #[inline]
    pub(super) fn token_str(&self) -> &'a str {
        Self::slice_str(self.lexer.source, self.token.span)
    }

    #[inline]
    fn is_name(&self, expected: &str) -> bool {
        matches!(self.token.kind, Kind::Name) && self.token_str() == expected
    }

    fn diagnostic_token_span(&self) -> Span {
        if matches!(
            self.token.kind,
            Kind::String(_) | Kind::StringTemplate(_) | Kind::StringError(_)
        ) {
            let text = &self
                .lexer
                .source
                .range(self.token.span.start..self.token.span.end);
            let hashes = text.bytes().take_while(|&b| b == b'#').count();
            let quotes = if text.range(hashes..).starts_with("\"\"\"") {
                3
            } else {
                1
            };
            Span::new(
                self.token.span.start,
                self.token.span.start + hashes + quotes,
            )
        } else {
            self.token.span
        }
    }

    fn unexpected(&self, expected: Option<&str>) -> Diagnostic {
        self.unexpected_at(expected, true)
    }

    fn unexpected_at(&self, expected: Option<&str>, insertion_position: bool) -> Diagnostic {
        let eof = self.token.kind == Kind::Eof;
        // Pinned Lexer emits STRING_START/STRING_MULTI_START before content.
        // Our lexer coalesces strings, so grammar errors must recover the
        // opening-delimiter token rather than display/highlight the full value.
        let token_span = self.diagnostic_token_span();
        let token = if eof && insertion_position {
            PklString::from("EOF")
        } else {
            self.lexer
                .source
                .range(token_span.start..token_span.end)
                .to_pkl_string()
        };
        let mut message = PklStringBuilder::default();
        if eof && expected.is_none() {
            message.push_str("Unexpected end of file.");
        } else {
            message.push_str("Unexpected token `");
            message.push_value(&token);
            message.push_str("`.");
            if let Some(expected) = expected {
                message.push_str(&format!(" Expected `{expected}`."));
            }
        }
        let message = message.finish();
        let synthetic =
            insertion_position && (eof || (expected.is_some() && self.gap.newlines > 0));
        let mut diagnostic = Diagnostic::language(
            DiagnosticOrigin::Parser,
            DiagnosticKind::Syntax,
            if synthetic {
                Span::new(self.previous_end, self.previous_end)
            } else {
                token_span
            },
            message,
        );
        if synthetic {
            diagnostic.highlight_length_utf16 = Some(1);
        }
        diagnostic
    }

    fn expect(&mut self, expected: char) -> Result<Token, Diagnostic> {
        if !self.is_symbol(expected) {
            return Err(self.unexpected(Some(&expected.to_string())));
        }
        self.advance()
    }

    fn identifier(&mut self) -> Result<(PklString, Span), Diagnostic> {
        let name = match &self.token.kind {
            Kind::QuotedName(_) => {
                let token = self.advance()?;
                let Kind::QuotedName(name) = token.kind else {
                    unreachable!();
                };
                return Ok((name, token.span));
            }
            Kind::Name => {
                let name = self.token_str();
                if is_keyword(name) || name == "_" {
                    let display = if name == "read?" {
                        "read_question"
                    } else {
                        name
                    };
                    return Err(Diagnostic::language(
                        DiagnosticOrigin::Parser,
                        DiagnosticKind::Syntax,
                        self.token.span,
                        format!(
                            "Keyword `{display}` is not allowed here.\n\nIf you must use this name as identifier, enclose it in backticks."
                        ),
                    ));
                }
                PklString::from(name)
            }
            // ParserImpl.parseIdentifier uses parserError with the raw current
            // FullToken text/span. Only expect() substitutes EOF and inserts a
            // location after the previous token across EOF or a line boundary.
            _ => return Err(self.unexpected_at(Some("identifier"), false)),
        };
        let token = self.advance()?;
        Ok((name, token.span))
    }

    fn doc_comment(&mut self) -> Result<Option<DocComment>, Diagnostic> {
        if self.token.kind != Kind::DocComment {
            return Ok(None);
        }
        let mut sections = vec![self.token.span];
        let mut newlines = self.advance_comment()?;
        while matches!(
            self.token.kind,
            Kind::DocComment | Kind::LineComment | Kind::BlockComment
        ) {
            if newlines > 1 {
                if self.token.kind != Kind::DocComment {
                    self.advance_comment()?;
                }
                break;
            }
            if self.token.kind == Kind::DocComment {
                sections.push(self.token.span);
            }
            newlines = self.advance_comment()?;
        }
        while matches!(self.token.kind, Kind::LineComment | Kind::BlockComment) {
            self.advance_comment()?;
        }
        Ok(Some(DocComment { sections }))
    }

    fn advance_comment(&mut self) -> Result<usize, Diagnostic> {
        self.previous_end = self.token.span.end;
        (self.token, self.gap) = Self::read_token(&mut self.lexer, false, true)?;
        Ok(self.gap.newlines)
    }

    fn dangling_doc_comment(&self) -> Diagnostic {
        Diagnostic::language(
            DiagnosticOrigin::Parser,
            DiagnosticKind::Syntax,
            self.token.span,
            "Dangling documentation comment.\n\nDocumentation comments must be attached to modules, classes, typealiases, methods, or properties.",
        )
    }

    fn advance_constant(&mut self) -> Result<Token, Diagnostic> {
        let previous = self.token.clone();
        self.previous_end = previous.span.end;
        let (mut token, gap) = Self::read_token(&mut self.lexer, true, false)?;
        if let Kind::StringStart(first) = token.kind {
            token.kind = self
                .lexer
                .string_in_context(token.span.start, first, true)?;
            token.span.end = self.lexer.cursor;
        }
        self.token = token;
        self.gap = gap;
        Ok(previous)
    }

    fn string_constant(&mut self) -> Result<(PklString, Span), Diagnostic> {
        match self.token.kind.clone() {
            Kind::String(text) => Ok((text, self.advance()?.span)),
            Kind::StringError(error) => Err(*error),
            Kind::StringTemplate(parts) => {
                let span = parts
                    .iter()
                    .find_map(|part| match part {
                        StringPart::Expression(_, span) => Some(*span),
                        _ => None,
                    })
                    .unwrap_or(self.token.span);
                let prefix = &self.lexer.source.range(span.start..span.end);
                let width = 2 + prefix.bytes().skip(1).take_while(|&b| b == b'#').count();
                Err(Diagnostic::language(
                    DiagnosticOrigin::Parser,
                    DiagnosticKind::Syntax,
                    Span::new(span.start, span.start + width),
                    "String constant cannot have interpolated values.",
                ))
            }
            _ => Err(self.unexpected(Some("\""))),
        }
    }

    fn annotations(&mut self) -> Result<Vec<Expr>, Diagnostic> {
        let mut annotations = Vec::new();
        while self.is_symbol('@') {
            let start = self.advance()?.span.start;
            let ty = self.type_expression()?;
            let mut parameters = Vec::new();
            let members = if self.is_symbol('{') {
                let mut build = self.start_object(None, None, self.token.span.start, false)?;
                parameters = std::mem::take(&mut build.parameters);
                let mut body = self.expression_machine(0, Some(build))?;
                Self::take_object_members(&mut body)
            } else {
                Vec::new()
            };
            annotations.push(Expr {
                kind: ExprKind::Annotation {
                    parameters,
                    ty,
                    members,
                },
                span: Span::new(start, self.previous_end),
            });
        }
        Ok(annotations)
    }

    fn modifiers(&mut self) -> Result<Vec<Modifier>, Diagnostic> {
        let mut modifiers = Vec::new();
        loop {
            let kind = if self.is_name("abstract") {
                ModifierKind::Abstract
            } else if self.is_name("open") {
                ModifierKind::Open
            } else if self.is_name("local") {
                ModifierKind::Local
            } else if self.is_name("hidden") {
                ModifierKind::Hidden
            } else if self.is_name("external") {
                ModifierKind::External
            } else if self.is_name("fixed") {
                ModifierKind::Fixed
            } else if self.is_name("const") {
                ModifierKind::Const
            } else {
                break;
            };
            let span = self.advance()?.span;
            modifiers.push(Modifier { kind, span });
        }
        Ok(modifiers)
    }

    fn module_declaration(
        &mut self,
        modifiers: Vec<Modifier>,
        annotations: Vec<Expr>,
        doc_comment: Option<DocComment>,
    ) -> Result<Option<ModuleDeclaration>, Diagnostic> {
        let start = modifiers
            .first()
            .map_or(self.token.span.start, |modifier| modifier.span.start);
        let name = if self.is_name("module") {
            self.advance()?;
            let mut path = vec![self.identifier()?.0];
            while self.is_symbol('.') {
                self.advance()?;
                path.push(self.identifier()?.0);
            }
            Some(path)
        } else {
            None
        };
        let parent = if self.is_name("extends") || self.is_name("amends") {
            let kind = if self.is_name("extends") {
                ModuleParentKind::Extends
            } else {
                ModuleParentKind::Amends
            };
            let begin = self.advance_constant()?.span.start;
            let (uri, uri_span) = self.string_constant()?;
            let end = uri_span.end;
            Some(ModuleParent {
                kind,
                uri,
                span: Span::new(begin, end),
            })
        } else {
            None
        };
        Ok(if name.is_some() || parent.is_some() {
            Some(ModuleDeclaration {
                doc_comment,
                annotations,
                name,
                parent,
                modifiers,
                span: Span::new(start, self.previous_end),
            })
        } else {
            None
        })
    }

    fn member_list(
        &mut self,
        context: MemberContext,
        mut initial: Option<(Vec<Modifier>, Vec<Expr>, Option<DocComment>)>,
    ) -> Result<Vec<Member>, Diagnostic> {
        let mut members = Vec::new();
        while self.token.kind != Kind::Eof
            && !(context != MemberContext::Module && self.is_symbol('}'))
        {
            if context == MemberContext::Module && self.is_name("import") {
                return Err(Diagnostic::language(
                    DiagnosticOrigin::Parser,
                    DiagnosticKind::Syntax,
                    self.token.span,
                    "Keyword `import` is not allowed here.\n\nIf you must use this name as identifier, enclose it in backticks.",
                ));
            }
            if !self.is_symbol('@')
                && !matches!(
                    self.token.kind,
                    Kind::Name | Kind::QuotedName(_) | Kind::DocComment
                )
            {
                if context == MemberContext::Class {
                    // ParserImpl.parseClassBody falls through to
                    // parseClassProperty, whose next token is an identifier.
                    return Err(self.unexpected(Some("identifier")));
                }
                return Err(Diagnostic::language(
                    DiagnosticOrigin::Parser,
                    DiagnosticKind::Syntax,
                    self.diagnostic_token_span(),
                    "Invalid token at position. Expected a class, typealias, method, or property.",
                ));
            }
            members.push(self.member(context, initial.take())?);
        }
        Ok(members)
    }

    fn import(&mut self) -> Result<Member, Diagnostic> {
        let keyword = self.advance_constant()?;
        let start = keyword.span.start;
        let glob = self.is_symbol('*') && self.token.span.start == keyword.span.end;
        if glob {
            self.advance_constant()?;
        }
        let (uri, uri_span) = self.string_constant()?;
        let explicit_alias = self.is_name("as");
        let (name, _) = if explicit_alias {
            self.advance()?;
            self.identifier()?
        } else {
            // Module URI loading is deliberately bounded separately from parsing.
            // Pkl's opaque standard-library URIs use the last dotted segment;
            // hierarchical module URIs use the filename without its extension.
            let source = SourceText::from(uri.clone());
            let view = source.entire();
            let name = if let Some(opaque) = view.strip_prefix("pkl:") {
                opaque.rsplit_once(".").map_or(opaque, |(_, name)| name)
            } else {
                let path = view.rsplit_once("#").map_or(view, |(_, path)| path);
                let filename = path.rsplit_once("/").map_or(path, |(_, filename)| filename);
                filename.rsplit_once(".").map_or(filename, |(name, _)| name)
            };
            (name.to_pkl_string(), uri_span)
        };
        let clause_alias = Some(explicit_alias.then(|| name.clone()));
        let span = Span::new(start, self.previous_end);
        Ok(Member {
            doc_comment: None,
            annotations: Vec::new(),
            name,
            name_span: span,
            amendment_body_span: None,
            expr: Expr {
                kind: ExprKind::Import {
                    uri,
                    glob,
                    uri_span,
                    clause_alias,
                },
                span,
            },
            span,
            local: true,
            ty: None,
            modifiers: vec![
                Modifier {
                    kind: ModifierKind::Local,
                    span,
                },
                Modifier {
                    kind: ModifierKind::Const,
                    span,
                },
            ],
            override_fixed_span: None,
            override_const_span: None,
        })
    }

    fn member(
        &mut self,
        context: MemberContext,
        initial: Option<(Vec<Modifier>, Vec<Expr>, Option<DocComment>)>,
    ) -> Result<Member, Diagnostic> {
        let (modifiers, annotations, doc_comment) = match initial {
            Some(initial) => initial,
            None => {
                let documented = self.doc_comment()?;
                let annotations = self.annotations()?;
                (self.modifiers()?, annotations, documented)
            }
        };
        if self.token.kind == Kind::DocComment {
            return Err(self.dangling_doc_comment());
        }
        if self.token.kind == Kind::Eof {
            return Err(Diagnostic::language(
                DiagnosticOrigin::Parser,
                DiagnosticKind::Syntax,
                self.token.span,
                "Unexpected end of file.",
            ));
        }
        let start = modifiers
            .first()
            .map_or(self.token.span.start, |modifier| modifier.span.start);
        let local = modifiers
            .iter()
            .any(|modifier| modifier.kind == ModifierKind::Local);
        let method = self.is_name("function");
        let class = self.is_name("class");
        let alias = self.is_name("typealias");
        // Property/method lexical declarations use syntactic locality;
        // class/typealias value members use the computed modifier flags.
        let local = if class || alias {
            modifier_flags(&modifiers) & ModifierKind::Local.flag() != 0
        } else {
            local
        };
        if (class || alias) && context != MemberContext::Module {
            return Err(self.unexpected(Some("property or method")));
        }
        if method || class || alias {
            self.advance()?;
        }
        if context == MemberContext::Object
            && modifiers.is_empty()
            && (self.is_name("unknown") || self.is_name("nothing"))
        {
            return Err(self.unexpected(Some("}")));
        }
        let (name, name_span) = self.identifier()?;
        self.member_path.push(name.clone());
        let mut amendment_body_span = None;
        let (expr, ty) = if class {
            let type_parameters = self.type_parameters(true)?;
            let superclass = if self.is_name("extends") {
                self.advance()?;
                Some(self.type_expression()?)
            } else {
                None
            };
            let header_span = Span::new(start, self.previous_end);
            let class_members = if self.is_symbol('{') {
                if self.skip_class_bodies && context == MemberContext::Module {
                    let rest = self.lexer.source.range(self.lexer.cursor..);
                    let offset = rest
                        .find("\n}")
                        .expect("pinned base class body closing brace");
                    let close_end = self.lexer.cursor + offset + 2;
                    self.previous_end = close_end;
                    self.lexer.cursor = close_end;
                    let (next, gap) = Self::read_token(&mut self.lexer, false, false)?;
                    self.token = next;
                    self.gap = gap;
                    Vec::new()
                } else {
                    self.advance()?;
                    let members = self.member_list(MemberContext::Class, None)?;
                    if self.token.kind == Kind::Eof {
                        let mut error = self.unexpected(None);
                        error.message = "Missing `}` delimiter.".to_owned().into();
                        return Err(error);
                    }
                    self.expect('}')?;
                    members
                }
            } else {
                Vec::new()
            };
            (
                Expr {
                    kind: ExprKind::Class {
                        type_parameters,
                        superclass,
                        members: class_members,
                        header_span,
                    },
                    span: Span::new(start, self.previous_end),
                },
                None,
            )
        } else if alias {
            let type_parameters = self.type_parameters(true)?;
            let header_span = Span::new(start, self.previous_end);
            self.expect('=')?;
            let ty = self.type_expression()?;
            let span = Span::new(start, ty.span.end);
            (
                Expr {
                    kind: ExprKind::TypeAlias {
                        type_parameters,
                        ty,
                        header_span,
                    },
                    span,
                },
                None,
            )
        } else if method {
            let type_parameters_start = self.token.span.start;
            let type_parameters = self.type_parameters(false)?;
            let type_parameters_span = (!type_parameters.is_empty())
                .then(|| Box::new(Span::new(type_parameters_start, self.previous_end)));
            let parameters = self.parameters()?;
            let return_type = self.type_annotation()?;
            let header_span = Span::new(start, self.previous_end);
            let body = if self.is_symbol('=') {
                self.advance()?;
                self.expression_expected(0, (context == MemberContext::Object).then_some('}'))?
            } else if context != MemberContext::Object {
                Expr {
                    kind: ExprKind::Uninitialized,
                    span: header_span,
                }
            } else {
                return Err(self.unexpected(Some("=")));
            };
            let span = Span::new(start, body.span.end);
            (
                Expr {
                    kind: ExprKind::Function {
                        type_parameters,
                        type_parameters_span,
                        header_span,
                        parameters,
                        return_type,
                        body: Box::new(body),
                        method: true,
                    },
                    span,
                },
                None,
            )
        } else {
            let ty = self.type_annotation()?;
            let expr = if self.is_symbol('=') {
                self.advance()?;
                self.expression_expected(0, (context == MemberContext::Object).then_some('}'))?
            } else if self.is_symbol('{') && ty.is_some() {
                return Err(Diagnostic::language(
                    DiagnosticOrigin::Parser,
                    DiagnosticKind::Syntax,
                    self.token.span,
                    "Properties with type annotations cannot have object bodies.\n\nTo define both a type annotation and an object body, try using assignment instead.\nFor example: `obj: Bird = new { ... }`.",
                ));
            } else if self.is_symbol('{') {
                let body_start = self.token.span.start;
                let parent = Expr {
                    kind: ExprKind::Member(
                        Box::new(Expr {
                            kind: ExprKind::Super,
                            span: name_span,
                        }),
                        name.clone(),
                    ),
                    span: name_span,
                };
                let mut value = self.object(Some(parent))?;
                amendment_body_span = Some(Span::new(body_start, value.span.end));
                while self.is_symbol('{') {
                    self.expression_step()?;
                    value = self.object(Some(value))?;
                }
                value
            } else if context != MemberContext::Object {
                if ty.is_none() {
                    // parseClassProperty rejects an absent type/value/body at
                    // the declared name, before consuming the next member.
                    // Object properties use a different parser production.
                    return Err(Diagnostic::language(
                        DiagnosticOrigin::Parser,
                        DiagnosticKind::Syntax,
                        name_span,
                        "Invalid property definition. Expected a type annotation, `=` or `{`.",
                    ));
                }
                Expr {
                    kind: ExprKind::Uninitialized,
                    span: Span::new(name_span.start, self.previous_end),
                }
            } else {
                return Err(self.unexpected(Some("=")));
            };
            (expr, ty)
        };
        let end = expr.span.end;
        self.member_path.pop();
        let header_end = ty.as_ref().map_or(name_span.end, |ty| ty.span.end);
        let override_modifier_span = |word: &str| {
            let source = self.lexer.source;
            let begin = source
                .range(start..header_end)
                .find(word)
                .map(|offset| start + offset)
                // String.indexOf returns -1 when repeated flags carry into a
                // modifier absent from the authored header.
                .or_else(|| {
                    source
                        .range(..start)
                        .characters()
                        .next_back()
                        .map(|(index, _)| index)
                })?;
            let mut end = begin;
            let mut units = 0;
            for (_, character) in source.range(begin..).characters() {
                if units >= word.len() {
                    break;
                }
                units += character.len_utf16();
                end += character.len_bytes();
            }
            Some(Span::new(begin, end))
        };
        let override_fixed_span = override_modifier_span("fixed");
        let override_const_span = override_modifier_span("const");
        Ok(Member {
            doc_comment,
            annotations,
            name,
            name_span,
            amendment_body_span,
            expr,
            span: Span::new(start, end),
            local,
            ty,
            modifiers,
            override_fixed_span,
            override_const_span,
        })
    }

    fn type_parameters(&mut self, allow_variance: bool) -> Result<Vec<TypeParameter>, Diagnostic> {
        if !self.is_symbol('<') {
            return Ok(Vec::new());
        }
        self.advance()?;
        let mut parameters = Vec::new();
        loop {
            let start = self.token.span.start;
            let variance = if self.is_name("in") {
                if !allow_variance {
                    return Err(Diagnostic::language(
                        DiagnosticOrigin::Parser,
                        DiagnosticKind::Syntax,
                        self.token.span,
                        "Variance modifiers may only be applied to type parameters on classes or typealiases.",
                    ));
                }
                self.advance()?;
                Variance::In
            } else if self.is_name("out") {
                if !allow_variance {
                    return Err(Diagnostic::language(
                        DiagnosticOrigin::Parser,
                        DiagnosticKind::Syntax,
                        self.token.span,
                        "Variance modifiers may only be applied to type parameters on classes or typealiases.",
                    ));
                }
                self.advance()?;
                Variance::Out
            } else {
                Variance::Invariant
            };
            let (name, span) = self.identifier()?;
            parameters.push(TypeParameter {
                name,
                variance,
                span: Span::new(start, span.end),
            });
            if !self.is_symbol(',') {
                break;
            }
            self.advance()?;
            if self.is_symbol('>') {
                break;
            }
        }
        self.expect('>')?;
        Ok(parameters)
    }

    fn is_type_arg_candidate(&mut self, offset: usize) -> bool {
        if self.type_arg_candidates.is_none() {
            const BRACKET: usize = usize::MAX;
            let mut lexer = self.lexer.clone();
            let mut found = Vec::new();
            let mut pending = vec![self.token.span.start];
            let mut current_pending = usize::MAX;
            while let Ok(token) = lexer.next_with_comments(false, true) {
                match token.kind {
                    Kind::Eof => break,
                    Kind::LineComment | Kind::BlockComment | Kind::Symbol(';') => continue,
                    _ => {}
                }
                if current_pending != usize::MAX {
                    if token.kind == Kind::Symbol('(') {
                        found.push(current_pending);
                    }
                    current_pending = usize::MAX;
                }
                match token.kind {
                    Kind::Symbol('<') => pending.push(token.span.start),
                    Kind::Symbol('>') => {
                        if pending.last().is_some_and(|&v| v != BRACKET) {
                            current_pending = pending.pop().unwrap();
                        }
                    }
                    Kind::Symbol('(' | '[' | '{') => pending.push(BRACKET),
                    Kind::Symbol(')' | ']' | '}') => {
                        while let Some(top) = pending.pop() {
                            if top == BRACKET {
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
            found.sort_unstable();
            self.type_arg_candidates = Some(found);
        }
        self.type_arg_candidates
            .as_ref()
            .is_some_and(|candidates| candidates.binary_search(&offset).is_ok())
    }

    fn try_parse_type_argument_list(&mut self) -> Result<Option<Vec<Type>>, Diagnostic> {
        let lt_offset = self.token.span.start;
        if !self.is_symbol('<')
            || !self.same_line()
            || self.failed_type_arg_attempts.contains(&lt_offset)
            || !self.is_type_arg_candidate(lt_offset)
        {
            return Ok(None);
        }
        let saved_lexer = self.lexer.clone();
        let saved_token = self.token.clone();
        let saved_gap = self.gap;
        let saved_depth = self.depth;
        let saved_previous_end = self.previous_end;
        let saved_expectation = self.expectation.clone();
        let saved_expressions = self.expressions;
        let saved_pending_len = self.pending.len();
        let saved_folded = std::mem::take(&mut self.folded_integer_spans);
        let saved_interpolations = std::mem::take(&mut self.interpolation_spans);
        let saved_undo = self.entry_counts_undo.replace(Vec::new());
        let saved_is_speculative = self.is_speculative_parse;
        self.is_speculative_parse = true;

        let parsed = (|| -> Result<Vec<Type>, Diagnostic> {
            self.advance()?;
            if self.is_symbol('>') {
                let mut error = self.unexpected(None);
                error.message.push_str(" Expected a type.");
                return Err(error);
            }
            let mut types = Vec::new();
            loop {
                types.push(self.type_inner(None)?);
                if !self.is_symbol(',') {
                    break;
                }
                self.advance()?;
                if self.is_symbol('>') {
                    break;
                }
            }
            self.expect('>')?;
            Ok(types)
        })();

        self.is_speculative_parse = saved_is_speculative;

        match parsed {
            Ok(type_args) if self.is_symbol('(') && self.same_line() => {
                let mut new_folded =
                    std::mem::replace(&mut self.folded_integer_spans, saved_folded);
                self.folded_integer_spans.append(&mut new_folded);
                let mut new_interpolations =
                    std::mem::replace(&mut self.interpolation_spans, saved_interpolations);
                self.interpolation_spans.append(&mut new_interpolations);
                let new_undo = std::mem::replace(&mut self.entry_counts_undo, saved_undo);
                if let (Some(parent_undo), Some(added_undo)) =
                    (&mut self.entry_counts_undo, new_undo)
                {
                    parent_undo.extend(added_undo);
                }
                Ok(Some(type_args))
            }
            Err(err)
                if self.speculative_token_count > MAX_SPECULATIVE_TOKEN_COUNT
                    || err.disposition == crate::diagnostic::FailureDisposition::LimitExceeded =>
            {
                Err(err)
            }
            _ => {
                if let Some(undo) = self.entry_counts_undo.take() {
                    for (key, prev) in undo.into_iter().rev() {
                        if prev == 0 {
                            self.entry_counts.remove(&key);
                        } else {
                            self.entry_counts.insert(key, prev);
                        }
                    }
                }
                self.entry_counts_undo = saved_undo;
                self.folded_integer_spans = saved_folded;
                self.interpolation_spans = saved_interpolations;
                self.pending.truncate(saved_pending_len);
                self.lexer = saved_lexer;
                self.token = saved_token;
                self.gap = saved_gap;
                self.depth = saved_depth;
                self.previous_end = saved_previous_end;
                self.expectation = saved_expectation;
                self.expressions = saved_expressions;
                self.failed_type_arg_attempts.insert(lt_offset);
                Ok(None)
            }
        }
    }

    fn expression_expected(
        &mut self,
        precedence: u8,
        expectation: Option<char>,
    ) -> Result<Expr, Diagnostic> {
        self.expression_with_expectation(precedence, expectation.map(|ch| ch.to_string()))
    }

    fn expression_with_expectation(
        &mut self,
        precedence: u8,
        expectation: Option<String>,
    ) -> Result<Expr, Diagnostic> {
        let previous = std::mem::replace(&mut self.expectation, expectation);
        let result = self.expression(precedence);
        self.expectation = previous;
        result
    }

    fn expression(&mut self, minimum_precedence: u8) -> Result<Expr, Diagnostic> {
        // Only unconverted grammar scopes consume the native call stack. The
        // ordinary Pratt expression machine below stores its continuations on
        // the heap; one shared work budget bounds both wide and deep inputs.
        if self.depth >= 32 {
            return Err(Diagnostic::limit(
                DiagnosticOrigin::Parser,
                "expression-scope-depth-32",
                self.token.span,
                "Expression scope nesting limit exceeded.",
            ));
        }
        self.depth += 1;
        let result = self.expression_inner(minimum_precedence);
        self.depth -= 1;
        result
    }

    fn enter_expression_scope(&mut self) -> Result<(), Diagnostic> {
        if self.depth >= 32 {
            return Err(Diagnostic::limit(
                DiagnosticOrigin::Parser,
                "expression-scope-depth-32",
                self.token.span,
                "Expression scope nesting limit exceeded.",
            ));
        }
        self.depth += 1;
        Ok(())
    }

    fn expression_step(&mut self) -> Result<(), Diagnostic> {
        if self.is_speculative_parse {
            return Ok(());
        }
        self.expressions += 1;
        if self.expressions > 65_536 {
            return Err(Diagnostic::limit(
                DiagnosticOrigin::Parser,
                "expression-work-65536",
                self.token.span,
                "Expression work limit exceeded.",
            ));
        }
        Ok(())
    }

    fn expression_inner(&mut self, minimum_precedence: u8) -> Result<Expr, Diagnostic> {
        self.expression_machine(minimum_precedence, None)
    }

    fn expression_machine(
        &mut self,
        minimum_precedence: u8,
        initial_object: Option<Box<ObjectBuild>>,
    ) -> Result<Expr, Diagnostic> {
        self.interpolated_expression_machine(minimum_precedence, initial_object)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_object_build(
        &mut self,
        machine: &mut ExpressionMachine,
        mut build: Box<ObjectBuild>,
    ) -> Result<Option<ExpressionFlow>, Diagnostic> {
        if self.is_symbol('}') || self.token.kind == Kind::Eof {
            if self.token.kind == Kind::Eof {
                let mut error = self.unexpected(None);
                error.message = "Missing `}` delimiter.".to_owned().into();
                return Err(error);
            }
            let end = self.expect('}')?.span.end;
            self.depth -= 1;
            machine.current = Some(Expr {
                kind: if let Some(ty) = build.ty.take() {
                    ExprKind::New {
                        parameters: std::mem::take(&mut build.parameters),
                        ty,
                        members: std::mem::take(&mut build.members),
                    }
                } else {
                    ExprKind::Object {
                        parameters: std::mem::take(&mut build.parameters),
                        parent: build.parent.take().map(Box::new),
                        members: std::mem::take(&mut build.members),
                    }
                },
                span: Span::new(build.start, end),
            });
            if machine.object_root && machine.frames.is_empty() {
                return Ok(Some(ExpressionFlow::Done));
            }
            if !build.postfix {
                if self.is_symbol('{')
                    && machine.frames.last().is_some_and(|frame| {
                        matches!(
                            &frame.2,
                            ExpressionFrame::ObjectValue(_, ObjectValue::Property(_))
                                | ExpressionFrame::ObjectValue(
                                    _,
                                    ObjectValue::Entry(_, _, _, true, _)
                                )
                        )
                    })
                {
                    self.expression_step()?;
                    let parent = machine.current.take().expect("member amendment");
                    let start = parent.span.start;
                    machine.object_build =
                        Some(self.start_object(Some(parent), None, start, false)?);
                    return Ok(Some(ExpressionFlow::Continue));
                }
                machine.finish_expression = true;
            }
            return Ok(None);
        }
        let start = self.token.span.start;
        if self.is_name("class") || self.is_name("typealias") {
            let mut error = Diagnostic::language(
                DiagnosticOrigin::Parser,
                DiagnosticKind::Syntax,
                Span::new(self.previous_end, self.previous_end),
                "Missing `}` delimiter.",
            );
            error.highlight_length_utf16 = Some(1);
            return Err(error);
        }
        if self.is_name("unknown") || self.is_name("nothing") {
            return Err(self.unexpected(Some("}")));
        }
        if self.is_name("when") {
            self.advance()?;
            self.expect('(')?;
            machine.frames.push((
                machine.minimum,
                self.expectation.replace(")".into()),
                ExpressionFrame::WhenCondition(build, start),
            ));
        } else if self.is_name("for") {
            self.advance()?;
            self.expect('(')?;
            let mut parameters = vec![self.parameter()?];
            if self.is_symbol(',') {
                self.advance()?;
                parameters.push(self.parameter()?);
            }
            if !self.is_name("in") {
                return Err(self.unexpected(Some("in")));
            }
            self.advance()?;
            machine.frames.push((
                machine.minimum,
                self.expectation.replace(")".into()),
                ExpressionFrame::ForIterable(build, start, parameters),
            ));
        } else if self.is_operator("...") || self.is_operator("...?") {
            let nullable = self.is_operator("...?");
            self.advance()?;
            machine.frames.push((
                machine.minimum,
                self.expectation.replace("}".into()),
                ExpressionFrame::ObjectValue(build, ObjectValue::Spread(start, nullable)),
            ));
        } else if self.is_symbol('[') || self.is_operator("[[") {
            let predicate = self.is_operator("[[");
            self.advance()?;
            machine.frames.push((
                machine.minimum,
                self.expectation
                    .replace(if predicate { "]]" } else { "]" }.into()),
                ExpressionFrame::ObjectKey(build, start, predicate),
            ));
        } else if self.object_property()? {
            let mut head = self.object_property_head()?;
            if self.is_symbol('=') {
                self.advance()?;
                machine.frames.push((
                    machine.minimum,
                    self.expectation.replace("}".into()),
                    ExpressionFrame::ObjectValue(build, ObjectValue::Property(Box::new(head))),
                ));
            } else if self.is_symbol('{') && head.ty.is_none() && head.method.is_none() {
                head.amendment_body_start = Some(self.token.span.start);
                let parent = Expr {
                    kind: ExprKind::Member(
                        Box::new(Expr {
                            kind: ExprKind::Super,
                            span: head.name_span,
                        }),
                        head.name.clone(),
                    ),
                    span: head.name_span,
                };
                let child = self.start_object(Some(parent), None, head.name_span.start, false)?;
                machine.frames.push((
                    machine.minimum,
                    self.expectation.clone(),
                    ExpressionFrame::ObjectValue(build, ObjectValue::Property(Box::new(head))),
                ));
                machine.object_build = Some(child);
                machine.minimum = 0;
                return Ok(Some(ExpressionFlow::Continue));
            } else {
                return Err(self.unexpected(Some("=")));
            }
        } else {
            let previous = self.enter_entry_path(None);
            machine.frames.push((
                machine.minimum,
                self.expectation.replace("}".into()),
                ExpressionFrame::ObjectValue(build, ObjectValue::Element(start, previous)),
            ));
        }
        machine.minimum = 0;
        Ok(Some(ExpressionFlow::Continue))
    }

    fn expression_machine_step(
        &mut self,
        machine: &mut ExpressionMachine,
    ) -> Result<ExpressionFlow, Diagnostic> {
        if let Some(build) = machine.object_build.take()
            && let Some(flow) = self.step_object_build(machine, build)?
        {
            return Ok(flow);
        }
        if machine.current.is_none()
            && let Some(flow) = self.expression_machine_prefix(machine)?
        {
            return Ok(flow);
        }
        self.expression_step()?;
        let mut left = machine.current.take().expect("expression machine value");
        if let Some(flow) = self.expression_machine_postfix(machine, &mut left)? {
            return Ok(flow);
        }
        let Some((parent_minimum, expectation, frame)) = machine.frames.pop() else {
            machine.current = Some(left);
            return Ok(ExpressionFlow::Done);
        };
        machine.minimum = parent_minimum;
        self.expectation = expectation;
        self.expression_machine_pop_frame(machine, frame, left)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn expression_machine_prefix(
        &mut self,
        machine: &mut ExpressionMachine,
    ) -> Result<Option<ExpressionFlow>, Diagnostic> {
        self.expression_step()?;
        let span = self.token.span;
        if self.is_symbol('(') {
            let mut look = self.lexer.clone();
            let (t1, _) = Self::read_token(&mut look, false, false)?;
            let t1_is_underscore =
                matches!(t1.kind, Kind::Name) && Self::slice_str(self.lexer.source, t1.span) == "_";
            let t1_is_ident = !t1_is_underscore
                && (matches!(t1.kind, Kind::QuotedName(_))
                    || (matches!(t1.kind, Kind::Name)
                        && !is_keyword(Self::slice_str(self.lexer.source, t1.span))));
            let mut committed = t1_is_underscore || t1.kind == Kind::Symbol(')');
            let mut single_ident_lambda = false;
            if t1_is_ident {
                let (t2, _) = Self::read_token(&mut look, false, false)?;
                if matches!(t2.kind, Kind::Symbol(',' | ':')) {
                    committed = true;
                } else if t2.kind == Kind::Symbol(')')
                    && let Ok((t3, _)) = Self::read_token(&mut look, false, false)
                {
                    single_ident_lambda = matches!(t3.kind, Kind::Operator("->"));
                }
            }
            if committed || single_ident_lambda {
                let parameters = self.parameters()?;
                if !self.is_operator("->") {
                    return Err(self.unexpected(Some("->")));
                }
                let header = Span::new(span.start, self.previous_end);
                self.advance()?;
                self.enter_expression_scope()?;
                machine.frames.push((
                    machine.minimum,
                    self.expectation.clone(),
                    ExpressionFrame::Function(span.start, header, parameters),
                ));
                machine.minimum = 0;
                return Ok(Some(ExpressionFlow::Continue));
            } else {
                self.advance()?;
                machine.frames.push((
                    machine.minimum,
                    self.expectation.replace(")".into()),
                    ExpressionFrame::Group(span.start),
                ));
                machine.minimum = 0;
                return Ok(Some(ExpressionFlow::Continue));
            }
        }
        if self.is_name("new") {
            self.advance()?;
            return Ok(Some(ExpressionFlow::New { start: span.start }));
        }
        if self.is_name("if") {
            self.enter_expression_scope()?;
            self.advance()?;
            self.expect('(')?;
            machine.frames.push((
                machine.minimum,
                self.expectation.replace(")".into()),
                ExpressionFrame::IfCondition(span.start),
            ));
            machine.minimum = 0;
            return Ok(Some(ExpressionFlow::Continue));
        }
        if self.is_name("let") {
            self.enter_expression_scope()?;
            self.advance()?;
            self.expect('(')?;
            let name = if self.is_name("_") {
                self.advance()?;
                PklString::from("_")
            } else {
                self.identifier()?.0
            };
            let ty = self.type_annotation()?;
            self.expect('=')?;
            machine.frames.push((
                machine.minimum,
                self.expectation.replace(")".into()),
                ExpressionFrame::LetValue(span.start, name, ty),
            ));
            machine.minimum = 0;
            return Ok(Some(ExpressionFlow::Continue));
        }
        if self.is_name("throw") {
            self.advance()?;
            self.expect('(')?;
            machine.frames.push((
                machine.minimum,
                self.expectation.replace(")".into()),
                ExpressionFrame::Throw(span.start),
            ));
            machine.minimum = 0;
            return Ok(Some(ExpressionFlow::Continue));
        }
        if self.is_name("trace") {
            self.advance()?;
            self.expect('(')?;
            machine.frames.push((
                machine.minimum,
                self.expectation.replace(")".into()),
                ExpressionFrame::Trace(span.start),
            ));
            machine.minimum = 0;
            return Ok(Some(ExpressionFlow::Continue));
        }
        if self.is_name("read?") {
            self.advance()?;
            self.expect('(')?;
            machine.frames.push((
                machine.minimum,
                self.expectation.replace(")".into()),
                ExpressionFrame::ReadResourceOrNull(span.start),
            ));
            machine.minimum = 0;
            return Ok(Some(ExpressionFlow::Continue));
        }
        if self.is_symbol('-') || self.is_symbol('!') {
            let negate = self.is_symbol('-');
            self.advance()?;
            if negate && matches!(self.token.kind, Kind::Int) {
                let (next, _) = Self::read_token(&mut self.lexer.clone(), false, false)?;
                if !matches!(
                    next.kind,
                    Kind::Symbol('.' | '[') | Kind::Operator("?." | "!!")
                ) {
                    let token_span = self.token.span;
                    let text = self.token_str();
                    let value = self.integer_literal(text, true, token_span);
                    let end = self.advance()?.span.end;
                    self.folded_integer_spans
                        .insert(Span::new(span.start, end), token_span);
                    machine.current = Some(Expr {
                        kind: ExprKind::Int(value),
                        span: Span::new(span.start, end),
                    });
                }
            }
            if machine.current.is_none() {
                machine.frames.push((
                    machine.minimum,
                    self.expectation.clone(),
                    ExpressionFrame::Unary(
                        span.start,
                        if negate {
                            UnaryOp::Negate
                        } else {
                            UnaryOp::Not
                        },
                    ),
                ));
                machine.minimum = 11;
                return Ok(Some(ExpressionFlow::Continue));
            }
            return Ok(None);
        }
        if self.is_name("read") {
            self.advance()?;
            let glob = self.is_symbol('*');
            if glob {
                self.advance()?;
            }
            self.expect('(')?;
            machine.frames.push((
                machine.minimum,
                self.expectation.replace(")".into()),
                if glob {
                    ExpressionFrame::ReadResourceGlob(span.start)
                } else {
                    ExpressionFrame::ReadResource(span.start)
                },
            ));
            machine.minimum = 0;
            return Ok(Some(ExpressionFlow::Continue));
        }
        Ok(Some(ExpressionFlow::Primary))
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn expression_machine_postfix(
        &mut self,
        machine: &mut ExpressionMachine,
        left: &mut Expr,
    ) -> Result<Option<ExpressionFlow>, Diagnostic> {
        if machine.finish_expression {
            machine.finish_expression = false;
            return Ok(None);
        }
        if self.is_symbol('.') || self.is_operator("?.") {
            let nullable = self.is_operator("?.");
            self.advance()?;
            let (name, span) = self.identifier()?;
            let start = left.span.start;
            let taken = std::mem::replace(
                left,
                Expr {
                    kind: ExprKind::Uninitialized,
                    span: Span::new(0, 0),
                },
            );
            machine.current = Some(Expr {
                kind: if nullable {
                    ExprKind::NullableMember(Box::new(taken), name)
                } else {
                    ExprKind::Member(Box::new(taken), name)
                },
                span: Span::new(start, span.end),
            });
            return Ok(Some(ExpressionFlow::Continue));
        }
        if self.is_operator("!!") {
            let end = self.advance()?.span.end;
            let span = Span::new(left.span.start, end);
            let taken = std::mem::replace(
                left,
                Expr {
                    kind: ExprKind::Uninitialized,
                    span: Span::new(0, 0),
                },
            );
            machine.current = Some(Expr {
                kind: ExprKind::NonNull(Box::new(taken)),
                span,
            });
            return Ok(Some(ExpressionFlow::Continue));
        }
        // `super[...]` is an atom in the pinned grammar, so its required
        // bracket does not use the postfix continuation restriction.
        if self.is_symbol('[') && (matches!(left.kind, ExprKind::Super) || self.same_line()) {
            self.advance()?;
            let taken = std::mem::replace(
                left,
                Expr {
                    kind: ExprKind::Uninitialized,
                    span: Span::new(0, 0),
                },
            );
            machine.frames.push((
                machine.minimum,
                self.expectation.replace("]".into()),
                ExpressionFrame::Subscript(taken),
            ));
            machine.minimum = 0;
            machine.current = None;
            return Ok(Some(ExpressionFlow::Continue));
        }
        if (self.is_name("is") || self.is_name("as")) && machine.minimum <= 6 {
            let cast = self.is_name("as");
            self.advance()?;
            let taken = std::mem::replace(
                left,
                Expr {
                    kind: ExprKind::Uninitialized,
                    span: Span::new(0, 0),
                },
            );
            // The type may contain constraint expressions. Leave this
            // large dispatch frame before entering the type machine.
            machine.current = Some(taken);
            return Ok(Some(ExpressionFlow::TypeOperand { cast }));
        }
        if self.is_symbol('{') {
            // Pkl requires an explicitly parenthesized amendment parent.
            if !matches!(
                left.kind,
                ExprKind::Parenthesized(_) | ExprKind::New { .. } | ExprKind::Object { .. }
            ) {
                let parent = self
                    .lexer
                    .source
                    .range(left.span.start..left.span.end)
                    .to_pkl_string();
                let mut message = PklStringBuilder::default();
                message.push_str("Unexpected token: `{`.\n\nIf you meant to write an amends expression, wrap the parent in parentheses. Try: `(");
                message.push_value(&parent);
                message.push_str(") { ... }`");
                return Err(Diagnostic::language(
                    DiagnosticOrigin::Parser,
                    DiagnosticKind::Syntax,
                    self.token.span,
                    message.finish(),
                ));
            }
            let start = left.span.start;
            let taken = std::mem::replace(
                left,
                Expr {
                    kind: ExprKind::Uninitialized,
                    span: Span::new(0, 0),
                },
            );
            machine.object_build = Some(self.start_object(Some(taken), None, start, true)?);
            return Ok(Some(ExpressionFlow::Continue));
        }
        let can_call = matches!(
            left.kind,
            ExprKind::Name(_) | ExprKind::Member(_, _) | ExprKind::NullableMember(_, _)
        ) && !(matches!(left.kind, ExprKind::Name(_))
            && self
                .lexer
                .source
                .range(left.span.start..left.span.end)
                .starts_with("("));
        if can_call
            && self.is_symbol('<')
            && self.same_line()
            && let Some(type_arguments) = self.try_parse_type_argument_list()?
        {
            self.advance()?;
            let taken = std::mem::replace(
                left,
                Expr {
                    kind: ExprKind::Uninitialized,
                    span: Span::new(0, 0),
                },
            );
            if self.is_symbol(')') {
                let end = self.advance()?.span.end;
                let span = Span::new(taken.span.start, end);
                machine.current = Some(Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(taken),
                        type_arguments,
                        arguments: Vec::new(),
                    },
                    span,
                });
            } else {
                machine.frames.push((
                    machine.minimum,
                    self.expectation.take(),
                    ExpressionFrame::Arguments(taken, type_arguments, Vec::new()),
                ));
                machine.minimum = 0;
                machine.current = None;
            }
            return Ok(Some(ExpressionFlow::Continue));
        }
        if self.is_symbol('(') && self.same_line() {
            if !can_call {
                // Calls are only postfix syntax on unqualified or qualified
                // names. Let the enclosing grammar report its own delimiter.
                return Ok(None);
            }
            self.advance()?;
            let taken = std::mem::replace(
                left,
                Expr {
                    kind: ExprKind::Uninitialized,
                    span: Span::new(0, 0),
                },
            );
            if self.is_symbol(')') {
                let end = self.advance()?.span.end;
                let span = Span::new(taken.span.start, end);
                machine.current = Some(Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(taken),
                        type_arguments: Vec::new(),
                        arguments: Vec::new(),
                    },
                    span,
                });
            } else {
                machine.frames.push((
                    machine.minimum,
                    self.expectation.take(),
                    ExpressionFrame::Arguments(taken, Vec::new(), Vec::new()),
                ));
                machine.minimum = 0;
                machine.current = None;
            }
            return Ok(Some(ExpressionFlow::Continue));
        }
        let (precedence, op, right_associative) = match self.token.kind {
            Kind::Operator("??") => (1, BinaryOp::NullCoalesce, true),
            Kind::Operator("|>") => (2, BinaryOp::Pipe, false),
            Kind::Operator("||") => (3, BinaryOp::Or, false),
            Kind::Operator("&&") => (4, BinaryOp::And, false),
            Kind::Operator("==") => (5, BinaryOp::Equal, false),
            Kind::Operator("!=") => (5, BinaryOp::NotEqual, false),
            Kind::Symbol('<') => (7, BinaryOp::Less, false),
            Kind::Operator("<=") => (7, BinaryOp::LessEqual, false),
            Kind::Symbol('>') => (7, BinaryOp::Greater, false),
            Kind::Operator(">=") => (7, BinaryOp::GreaterEqual, false),
            Kind::Symbol('+') => (8, BinaryOp::Add, false),
            Kind::Symbol('-') => {
                if !self.same_line() {
                    return Ok(None);
                }
                (8, BinaryOp::Subtract, false)
            }
            Kind::Symbol('*') => (9, BinaryOp::Multiply, false),
            Kind::Symbol('/') => (9, BinaryOp::Divide, false),
            Kind::Operator("~/") => (9, BinaryOp::IntegerDivide, false),
            Kind::Symbol('%') => (9, BinaryOp::Remainder, false),
            Kind::Operator("**") => (10, BinaryOp::Power, true),
            _ => return Ok(None),
        };
        if precedence < machine.minimum {
            return Ok(None);
        }
        self.advance()?;
        let taken = std::mem::replace(
            left,
            Expr {
                kind: ExprKind::Uninitialized,
                span: Span::new(0, 0),
            },
        );
        machine.frames.push((
            machine.minimum,
            self.expectation.clone(),
            ExpressionFrame::Binary(taken, op),
        ));
        machine.minimum = precedence + u8::from(!right_associative);
        Ok(Some(ExpressionFlow::Continue))
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn expression_machine_pop_frame(
        &mut self,
        machine: &mut ExpressionMachine,
        frame: ExpressionFrame,
        left: Expr,
    ) -> Result<ExpressionFlow, Diagnostic> {
        let end = left.span.end;
        let left = match frame {
            ExpressionFrame::Group(start) => {
                let end = self.expect(')')?.span.end;
                Expr {
                    kind: ExprKind::Parenthesized(Box::new(left)),
                    span: Span::new(start, end),
                }
            }
            ExpressionFrame::Throw(start) => {
                let end = self.expect(')')?.span.end;
                Expr {
                    kind: ExprKind::Throw(Box::new(left)),
                    span: Span::new(start, end),
                }
            }
            ExpressionFrame::Trace(start) => {
                let end = self.expect(')')?.span.end;
                Expr {
                    kind: ExprKind::Trace(Box::new(left)),
                    span: Span::new(start, end),
                }
            }
            ExpressionFrame::ReadResourceOrNull(start) => {
                let end = self.expect(')')?.span.end;
                Expr {
                    kind: ExprKind::ReadResourceOrNull(Box::new(left)),
                    span: Span::new(start, end),
                }
            }
            ExpressionFrame::ReadResource(start) => {
                let end = self.expect(')')?.span.end;
                Expr {
                    kind: ExprKind::ReadResource(Box::new(left)),
                    span: Span::new(start, end),
                }
            }
            ExpressionFrame::ReadResourceGlob(start) => {
                let end = self.expect(')')?.span.end;
                Expr {
                    kind: ExprKind::ReadResourceGlob(Box::new(left)),
                    span: Span::new(start, end),
                }
            }
            ExpressionFrame::Unary(start, op) => Expr {
                kind: ExprKind::Unary {
                    op,
                    operand: Box::new(left),
                },
                span: Span::new(start, end),
            },
            ExpressionFrame::Binary(previous, op) => {
                let start = previous.span.start;
                Expr {
                    kind: ExprKind::Binary {
                        op,
                        left: Box::new(previous),
                        right: Box::new(left),
                    },
                    span: Span::new(start, end),
                }
            }
            ExpressionFrame::Subscript(receiver) => {
                let end = self.expect(']')?.span.end;
                let start = receiver.span.start;
                Expr {
                    kind: ExprKind::Subscript {
                        receiver: Box::new(receiver),
                        key: Box::new(left),
                    },
                    span: Span::new(start, end),
                }
            }
            ExpressionFrame::IfCondition(start) => {
                self.expect(')')?;
                machine.frames.push((
                    machine.minimum,
                    self.expectation.replace("else".into()),
                    ExpressionFrame::IfThen(start, left),
                ));
                machine.minimum = 0;
                return Ok(ExpressionFlow::Continue);
            }
            ExpressionFrame::IfThen(start, condition) => {
                if !self.is_name("else") {
                    return Err(self.unexpected(Some("else")));
                }
                self.advance()?;
                machine.frames.push((
                    machine.minimum,
                    self.expectation.clone(),
                    ExpressionFrame::IfElse(start, condition, left),
                ));
                machine.minimum = 0;
                return Ok(ExpressionFlow::Continue);
            }
            ExpressionFrame::IfElse(start, condition, then_branch) => {
                self.depth -= 1;
                Expr {
                    kind: ExprKind::If {
                        condition: Box::new(condition),
                        then_branch: Box::new(then_branch),
                        else_branch: Box::new(left),
                    },
                    span: Span::new(start, end),
                }
            }
            ExpressionFrame::LetValue(start, name, ty) => {
                self.expect(')')?;
                machine.frames.push((
                    machine.minimum,
                    self.expectation.take(),
                    ExpressionFrame::LetBody(start, name, ty, left),
                ));
                machine.minimum = 0;
                return Ok(ExpressionFlow::Continue);
            }
            ExpressionFrame::LetBody(start, name, ty, value) => {
                self.depth -= 1;
                Expr {
                    kind: ExprKind::Let {
                        name,
                        ty,
                        value: Box::new(value),
                        body: Box::new(left),
                    },
                    span: Span::new(start, end),
                }
            }
            ExpressionFrame::Function(start, header_span, parameters) => {
                self.depth -= 1;
                Expr {
                    kind: ExprKind::Function {
                        type_parameters: Vec::new(),
                        type_parameters_span: None,
                        header_span,
                        parameters,
                        return_type: None,
                        body: Box::new(left),
                        method: false,
                    },
                    span: Span::new(start, end),
                }
            }
            other => {
                return self.expression_machine_pop_object_frame(machine, other, left);
            }
        };
        machine.current = Some(left);
        Ok(ExpressionFlow::Continue)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn expression_machine_pop_object_frame(
        &mut self,
        machine: &mut ExpressionMachine,
        frame: ExpressionFrame,
        mut left: Expr,
    ) -> Result<ExpressionFlow, Diagnostic> {
        let end = left.span.end;
        let left = match frame {
            ExpressionFrame::ObjectValue(mut build, value) => {
                let span = Span::new(
                    match &value {
                        ObjectValue::Property(head) => head.start,
                        ObjectValue::Element(start, _)
                        | ObjectValue::Spread(start, _)
                        | ObjectValue::Entry(start, _, _, _, _) => *start,
                    },
                    end,
                );
                let member = match value {
                    ObjectValue::Property(head) => {
                        ObjectMember::Property(self.finish_object_property(*head, left))
                    }
                    ObjectValue::Element(_, previous) => {
                        self.exit_entry_path(previous);
                        ObjectMember::Element { value: left, span }
                    }
                    ObjectValue::Spread(_, nullable) => ObjectMember::Spread {
                        value: left,
                        nullable,
                        span,
                    },
                    ObjectValue::Entry(_, key, predicate, _, previous) => {
                        self.exit_entry_path(previous);
                        if predicate {
                            ObjectMember::Predicate {
                                condition: *key,
                                value: left,
                                span,
                            }
                        } else {
                            ObjectMember::Entry {
                                key: *key,
                                value: left,
                                span,
                            }
                        }
                    }
                };
                build.members.push(member);
                machine.object_build = Some(build);
                return Ok(ExpressionFlow::Continue);
            }
            ExpressionFrame::ObjectKey(build, start, predicate) => {
                if predicate && !self.is_symbol(']') {
                    return Err(self.unexpected(Some("]]")));
                }
                let close = self.expect(']')?;
                if predicate {
                    if !self.is_symbol(']') {
                        let mut error = self.unexpected(Some("]]"));
                        error.span = close.span;
                        return Err(error);
                    }
                    if self.token.span.start != close.span.end {
                        return Err(Diagnostic::language(
                            DiagnosticOrigin::Parser,
                            DiagnosticKind::Syntax,
                            close.span,
                            PklString::from("Unexpected token `")
                                .concat(
                                    &self
                                        .lexer
                                        .source
                                        .range(close.span.start..self.token.span.end)
                                        .to_pkl_string(),
                                )
                                .concat(&"`. Expected `]]`.".into()),
                        ));
                    }
                    self.advance()?;
                }
                let previous = self.enter_entry_path(Some(&left));
                if self.is_symbol('=') {
                    self.advance()?;
                    machine.frames.push((
                        machine.minimum,
                        self.expectation.replace("}".into()),
                        ExpressionFrame::ObjectValue(
                            build,
                            ObjectValue::Entry(start, Box::new(left), predicate, false, previous),
                        ),
                    ));
                } else {
                    if !self.is_symbol('{') {
                        return Err(self.unexpected(Some("{` or `=")));
                    }
                    let parent = Expr {
                        kind: ExprKind::EntryParent,
                        span: Span::new(start, self.previous_end),
                    };
                    machine.object_build =
                        Some(self.start_object(Some(parent), None, start, false)?);
                    machine.frames.push((
                        machine.minimum,
                        self.expectation.clone(),
                        ExpressionFrame::ObjectValue(
                            build,
                            ObjectValue::Entry(start, Box::new(left), predicate, true, previous),
                        ),
                    ));
                }
                machine.minimum = 0;
                return Ok(ExpressionFlow::Continue);
            }
            ExpressionFrame::WhenCondition(build, start) => {
                self.expect(')')?;
                machine.object_build =
                    Some(self.start_object(None, None, self.token.span.start, false)?);
                machine.frames.push((
                    machine.minimum,
                    self.expectation.clone(),
                    ExpressionFrame::WhenThen(build, start, left),
                ));
                machine.minimum = 0;
                return Ok(ExpressionFlow::Continue);
            }
            ExpressionFrame::WhenThen(mut build, start, condition) => {
                let then_parameters = Self::take_object_parameters(&mut left);
                let then_members = Self::take_object_members(&mut left);
                if self.is_name("else") {
                    self.advance()?;
                    machine.object_build =
                        Some(self.start_object(None, None, self.token.span.start, false)?);
                    machine.frames.push((
                        machine.minimum,
                        self.expectation.clone(),
                        ExpressionFrame::WhenElse(
                            build,
                            start,
                            condition,
                            then_members,
                            then_parameters,
                        ),
                    ));
                    machine.minimum = 0;
                } else {
                    build.members.push(ObjectMember::When {
                        then_parameters,
                        else_parameters: Vec::new(),
                        condition,
                        then_members,
                        else_members: Vec::new(),
                        span: Span::new(start, self.previous_end),
                    });
                    machine.object_build = Some(build);
                }
                return Ok(ExpressionFlow::Continue);
            }
            ExpressionFrame::WhenElse(
                mut build,
                start,
                condition,
                then_members,
                then_parameters,
            ) => {
                build.members.push(ObjectMember::When {
                    then_parameters,
                    else_parameters: Self::take_object_parameters(&mut left),
                    condition,
                    then_members,
                    else_members: Self::take_object_members(&mut left),
                    span: Span::new(start, self.previous_end),
                });
                machine.object_build = Some(build);
                return Ok(ExpressionFlow::Continue);
            }
            ExpressionFrame::ForIterable(build, start, parameters) => {
                self.expect(')')?;
                machine.object_build =
                    Some(self.start_object(None, None, self.token.span.start, false)?);
                machine.frames.push((
                    machine.minimum,
                    self.expectation.clone(),
                    ExpressionFrame::ForBody(build, start, parameters, left),
                ));
                machine.minimum = 0;
                return Ok(ExpressionFlow::Continue);
            }
            ExpressionFrame::ForBody(mut build, start, parameters, iterable) => {
                build.members.push(ObjectMember::For {
                    body_parameters: Self::take_object_parameters(&mut left),
                    parameters,
                    iterable,
                    members: Self::take_object_members(&mut left),
                    span: Span::new(start, self.previous_end),
                });
                machine.object_build = Some(build);
                return Ok(ExpressionFlow::Continue);
            }
            ExpressionFrame::Arguments(callee, type_arguments, mut arguments) => {
                arguments.push(left);
                if self.is_symbol(',') {
                    self.advance()?;
                    if !self.is_symbol(')') {
                        machine.frames.push((
                            machine.minimum,
                            self.expectation.take(),
                            ExpressionFrame::Arguments(callee, type_arguments, arguments),
                        ));
                        machine.minimum = 0;
                        return Ok(ExpressionFlow::Continue);
                    }
                }
                if !self.is_symbol(')') {
                    return Err(self.unexpected(Some(",` or `)")));
                }
                let end = self.advance()?.span.end;
                let start = callee.span.start;
                Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(callee),
                        type_arguments,
                        arguments,
                    },
                    span: Span::new(start, end),
                }
            }
            _ => unreachable!("non-object expression frame"),
        };
        machine.current = Some(left);
        Ok(ExpressionFlow::Continue)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn start_object(
        &mut self,
        parent: Option<Expr>,
        ty: Option<Type>,
        start: usize,
        postfix: bool,
    ) -> Result<Box<ObjectBuild>, Diagnostic> {
        self.enter_expression_scope()?;
        self.expect('{')?;
        let parameters = self.object_parameters()?;
        Ok(Box::new(ObjectBuild {
            start,
            parameters,
            parent,
            ty,
            members: Vec::new(),
            postfix,
        }))
    }

    fn object_parameters(&mut self) -> Result<Vec<Parameter>, Diagnostic> {
        let underscore = self.is_name("_");
        if !underscore
            && !match self.token.kind {
                Kind::QuotedName(_) => true,
                Kind::Name => !is_keyword(self.token_str()),
                _ => false,
            }
        {
            return Ok(Vec::new());
        }
        let (next, _) = Self::read_token(&mut self.lexer.clone(), false, false)?;
        if !underscore && !matches!(next.kind, Kind::Symbol(',' | ':') | Kind::Operator("->")) {
            return Ok(Vec::new());
        }
        if matches!(next.kind, Kind::Symbol(',') | Kind::Operator("->")) {
            let first = self.parameter()?;
            let mut parameters = vec![first];
            while self.is_symbol(',') {
                self.advance()?;
                if self.is_operator("->") {
                    break;
                }
                parameters.push(self.parameter()?);
            }
            if !self.is_operator("->") {
                return Err(self.unexpected(Some(",` or `->")));
            }
            self.advance()?;
            return Ok(parameters);
        }
        // Speculative lookahead without cloning the whole parser's accumulated
        // span/entry/diagnostic tables (which would turn `{ x: T }` into O(N^2)).
        // Move `entry_counts` in O(1) with a rollback log so computed entry keys
        // inside parameter type constraints see and preserve outer numbering.
        let mut candidate = Parser {
            lexer: self.lexer.clone(),
            token: self.token.clone(),
            gap: self.gap,
            depth: self.depth,
            previous_end: self.previous_end,
            expectation: None,
            expressions: self.expressions,
            pending: Vec::new(),
            member_path: self.member_path.clone(),
            entry_counts: std::mem::take(&mut self.entry_counts),
            entry_counts_undo: Some(Vec::new()),
            folded_integer_spans: std::collections::BTreeMap::new(),
            interpolation_spans: std::collections::BTreeMap::new(),
            skip_class_bodies: self.skip_class_bodies,
            type_arg_candidates: None,
            failed_type_arg_attempts: std::collections::BTreeSet::new(),
            speculative_token_count: self.speculative_token_count,
            is_speculative_parse: self.is_speculative_parse,
        };
        let restore_entry_counts = |target: &mut Self, mut cand: Parser<'a>| {
            if let Some(undo) = cand.entry_counts_undo.take() {
                for (key, prev) in undo.into_iter().rev() {
                    if prev == 0 {
                        cand.entry_counts.remove(&key);
                    } else {
                        cand.entry_counts.insert(key, prev);
                    }
                }
            }
            target.entry_counts = cand.entry_counts;
        };
        let first = match candidate.parameter() {
            Ok(param) => param,
            Err(err) => {
                restore_entry_counts(self, candidate);
                return Err(err);
            }
        };
        if !underscore && !candidate.is_symbol(',') && !candidate.is_operator("->") {
            self.expressions = candidate.expressions;
            restore_entry_counts(self, candidate);
            return Ok(Vec::new());
        }
        let mut parameters = vec![first];
        while candidate.is_symbol(',') {
            if let Err(err) = candidate.advance() {
                restore_entry_counts(self, candidate);
                return Err(err);
            }
            if candidate.is_operator("->") {
                break;
            }
            match candidate.parameter() {
                Ok(param) => parameters.push(param),
                Err(err) => {
                    restore_entry_counts(self, candidate);
                    return Err(err);
                }
            }
        }
        if !candidate.is_operator("->") {
            let err = candidate.unexpected(Some(",` or `->"));
            restore_entry_counts(self, candidate);
            return Err(err);
        }
        if let Err(err) = candidate.advance() {
            restore_entry_counts(self, candidate);
            return Err(err);
        }
        self.lexer = candidate.lexer;
        self.token = candidate.token;
        self.gap = candidate.gap;
        self.depth = candidate.depth;
        self.previous_end = candidate.previous_end;
        self.expectation = candidate.expectation;
        self.expressions = candidate.expressions;
        self.pending.extend(candidate.pending);
        self.entry_counts = candidate.entry_counts;
        if let (Some(parent_undo), Some(cand_undo)) =
            (&mut self.entry_counts_undo, candidate.entry_counts_undo)
        {
            parent_undo.extend(cand_undo);
        }
        self.folded_integer_spans
            .extend(candidate.folded_integer_spans);
        self.interpolation_spans
            .extend(candidate.interpolation_spans);
        Ok(parameters)
    }

    fn take_object_parameters(expression: &mut Expr) -> Vec<Parameter> {
        match &mut expression.kind {
            ExprKind::Object { parameters, .. } => std::mem::take(parameters),
            _ => unreachable!("generator body syntax"),
        }
    }

    fn take_object_members(expression: &mut Expr) -> Vec<ObjectMember> {
        match &mut expression.kind {
            ExprKind::Object { members, .. } => std::mem::take(members),
            _ => unreachable!("generator body syntax"),
        }
    }

    fn object_property(&mut self) -> Result<bool, Diagnostic> {
        Ok(match self.token.kind {
            Kind::Name if is_keyword(self.token_str()) => matches!(
                self.token_str(),
                "function"
                    | "local"
                    | "const"
                    | "hidden"
                    | "fixed"
                    | "external"
                    | "abstract"
                    | "open"
            ),
            Kind::Name | Kind::QuotedName(_) => matches!(
                Self::read_token(&mut self.lexer.clone(), false, false)?
                    .0
                    .kind,
                Kind::Symbol('=' | ':' | '{')
            ),
            _ => false,
        })
    }

    fn object_property_head(&mut self) -> Result<PropertyHead, Diagnostic> {
        let modifiers = self.modifiers()?;
        let start = modifiers
            .first()
            .map_or(self.token.span.start, |modifier| modifier.span.start);
        let local = modifiers
            .iter()
            .any(|modifier| modifier.kind == ModifierKind::Local);
        let method = self.is_name("function");
        if method {
            self.advance()?;
        }
        let (name, name_span) = self.identifier()?;
        self.member_path.push(name.clone());
        let (ty, method) = if method {
            let type_parameters_start = self.token.span.start;
            let type_parameters = self.type_parameters(false)?;
            let type_parameters_span = (!type_parameters.is_empty())
                .then(|| Box::new(Span::new(type_parameters_start, self.previous_end)));
            let parameters = self.parameters()?;
            let return_type = self.type_annotation()?;
            let header_span = Span::new(start, self.previous_end);
            (
                None,
                Some(MethodHead {
                    type_parameters,
                    type_parameters_span,
                    parameters,
                    return_type,
                    header_span,
                }),
            )
        } else {
            (self.type_annotation()?, None)
        };
        Ok(PropertyHead {
            start,
            name,
            name_span,
            amendment_body_start: None,
            local,
            modifiers,
            ty,
            method,
        })
    }

    fn finish_object_property(&mut self, head: PropertyHead, mut expr: Expr) -> Member {
        let PropertyHead {
            start,
            name,
            name_span,
            amendment_body_start,
            local,
            modifiers,
            ty,
            method,
        } = head;
        let end = expr.span.end;
        let amendment_body_span = amendment_body_start.map(|start| {
            let mut first_body = &expr;
            while let ExprKind::Object {
                parent: Some(parent),
                ..
            } = &first_body.kind
            {
                if parent.span == name_span {
                    break;
                }
                first_body = parent;
            }
            Span::new(start, first_body.span.end)
        });
        if let Some(MethodHead {
            type_parameters,
            type_parameters_span,
            parameters,
            return_type,
            header_span,
        }) = method
        {
            expr = Expr {
                kind: ExprKind::Function {
                    type_parameters,
                    type_parameters_span,
                    parameters,
                    return_type,
                    header_span,
                    body: Box::new(expr),
                    method: true,
                },
                span: Span::new(start, end),
            };
        }
        self.member_path.pop();
        let header_end = ty.as_ref().map_or(name_span.end, |ty| ty.span.end);
        let modifier_span = |word: &str| {
            let source = self.lexer.source;
            let begin = source
                .range(start..header_end)
                .find(word)
                .map(|offset| start + offset)
                .or_else(|| {
                    source
                        .range(..start)
                        .characters()
                        .next_back()
                        .map(|(index, _)| index)
                })?;
            let mut end = begin;
            let mut units = 0;
            for (_, character) in source.range(begin..).characters() {
                if units >= word.len() {
                    break;
                }
                units += character.len_utf16();
                end += character.len_bytes();
            }
            Some(Span::new(begin, end))
        };
        Member {
            doc_comment: None,
            annotations: Vec::new(),
            name,
            name_span,
            amendment_body_span,
            expr,
            span: Span::new(start, end),
            local,
            ty,
            modifiers,
            override_fixed_span: modifier_span("fixed"),
            override_const_span: modifier_span("const"),
        }
    }

    fn object(&mut self, parent: Option<Expr>) -> Result<Expr, Diagnostic> {
        let start = parent
            .as_ref()
            .map_or(self.token.span.start, |expr| expr.span.start);
        let build = self.start_object(parent, None, start, false)?;
        self.expression_machine(0, Some(build))
    }

    fn parameter(&mut self) -> Result<Parameter, Diagnostic> {
        let (name, span) = if self.is_name("_") {
            let token = self.advance()?;
            (PklString::from("_"), token.span)
        } else {
            self.identifier()?
        };
        let ty = self.type_annotation()?;
        let end = ty.as_ref().map_or(span.end, |ty| ty.span.end);
        Ok(Parameter {
            name,
            ty,
            span: Span::new(span.start, end),
        })
    }

    fn parameters(&mut self) -> Result<Vec<Parameter>, Diagnostic> {
        self.expect('(')?;
        let mut parameters = Vec::new();
        while !self.is_symbol(')') {
            parameters.push(self.parameter()?);
            if !self.is_symbol(',') {
                break;
            }
            self.advance()?;
            if self.is_symbol(')') {
                break;
            }
        }
        if !self.is_symbol(')') {
            return Err(self.unexpected(Some(",` or `)")));
        }
        self.advance()?;
        Ok(parameters)
    }

    fn arguments(&mut self) -> Result<Vec<Expr>, Diagnostic> {
        self.expect('(')?;
        let mut arguments = Vec::new();
        while !self.is_symbol(')') {
            arguments.push(self.expression_expected(0, None)?);
            if !self.is_symbol(',') {
                break;
            }
            self.advance()?;
        }
        if !self.is_symbol(')') {
            return Err(self.unexpected(Some(",` or `)")));
        }
        self.advance()?;
        Ok(arguments)
    }

    fn type_annotation(&mut self) -> Result<Option<Type>, Diagnostic> {
        if !self.is_symbol(':') {
            return Ok(None);
        }
        self.advance()?;
        self.type_expression().map(Some)
    }

    fn type_expression(&mut self) -> Result<Type, Diagnostic> {
        self.type_expression_expected(None)
    }

    fn type_expression_expected(
        &mut self,
        expected: Option<&'static str>,
    ) -> Result<Type, Diagnostic> {
        let depth = self.depth;
        let result = self.type_inner(expected);
        self.depth = depth;
        result
    }

    // Integer validation is deferred until syntax succeeds, but its authored
    // entry scope must be retained when the value is parsed. Key expressions
    // are visited before entering this scope, as in SymbolTable.
    fn enter_entry_path(&mut self, key: Option<&Expr>) -> Option<PklString> {
        let literal = key.and_then(|key| match &key.kind {
            ExprKind::String(value) => {
                Some(PklString::from("\"").concat(value).concat(&"\"".into()))
            }
            ExprKind::Int(value) => Some(value.to_string().into()),
            ExprKind::Float(value) => Some(crate::numeric::double_to_string(*value).into()),
            ExprKind::Bool(value) => Some(value.to_string().into()),
            _ => None,
        });
        let label = literal.unwrap_or_else(|| {
            let key = PklString::join(&self.member_path, ".");
            let count = self.entry_counts.entry(key.clone()).or_default();
            if let Some(undo) = &mut self.entry_counts_undo {
                undo.push((key, *count));
            }
            *count += 1;
            format!("#{count}").into()
        });
        let previous = self.member_path.pop();
        let parent = previous.clone().unwrap_or_default();
        self.member_path.push(
            parent
                .concat(&"[".into())
                .concat(&label)
                .concat(&"]".into()),
        );
        previous
    }

    fn exit_entry_path(&mut self, previous: Option<PklString>) {
        self.member_path.pop();
        if let Some(previous) = previous {
            self.member_path.push(previous);
        }
    }

    fn integer_literal(&mut self, text: &str, negative: bool, span: Span) -> i64 {
        match integer(text, negative, span) {
            Ok(value) => value,
            Err(mut diagnostic) => {
                if !self.member_path.is_empty() {
                    diagnostic.member = Some(Box::new(PklString::join(&self.member_path, ".")));
                }
                self.pending.push(diagnostic);
                0 // Never escapes public parsing while pending errors exist.
            }
        }
    }

    fn primary(&mut self) -> Result<Expr, Diagnostic> {
        let span = self.token.span;
        let kind = match &self.token.kind {
            Kind::Int => {
                let text = self.token_str();
                let value = self.integer_literal(text, false, span);
                self.advance()?;
                ExprKind::Int(value)
            }
            Kind::Float => {
                let text = self.token_str();
                let parsed = if text.contains('_') {
                    text.replace('_', "").parse::<f64>()
                } else {
                    text.parse::<f64>()
                };
                let value = parsed.map_err(|_| self.unexpected(Some("number")))?;
                self.advance()?;
                ExprKind::Float(value)
            }
            Kind::String(_) => {
                let Kind::String(text) = self.advance()?.kind else {
                    unreachable!();
                };
                ExprKind::String(text)
            }
            Kind::StringError(error) => return Err((**error).clone()),
            Kind::QuotedName(_) => {
                let Kind::QuotedName(name) = self.advance()?.kind else {
                    unreachable!();
                };
                ExprKind::Name(name)
            }
            Kind::Name => match self.token_str() {
                "true" => {
                    self.advance()?;
                    ExprKind::Bool(true)
                }
                "false" => {
                    self.advance()?;
                    ExprKind::Bool(false)
                }
                "null" => {
                    self.advance()?;
                    ExprKind::Null
                }
                "outer" => {
                    self.advance()?;
                    ExprKind::Outer
                }
                "module" => {
                    self.advance()?;
                    ExprKind::Module
                }
                "import" => {
                    let keyword = self.advance_constant()?;
                    let glob = self.is_symbol('*') && self.token.span.start == keyword.span.end;
                    if glob {
                        self.advance_constant()?;
                    }
                    self.expect('(')?;
                    let (uri, uri_span) = self.string_constant()?;
                    let end = self.expect(')')?.span.end;
                    return Ok(Expr {
                        kind: ExprKind::Import {
                            uri,
                            glob,
                            uri_span,
                            clause_alias: None,
                        },
                        span: Span::new(span.start, end),
                    });
                }
                "this" => {
                    self.advance()?;
                    ExprKind::This
                }
                "super" => {
                    self.advance()?;
                    if !self.is_symbol('.') && !self.is_symbol('[') {
                        return Err(self.unexpected(Some("[")));
                    }
                    ExprKind::Super
                }
                name => {
                    if is_keyword(name) || name == "_" {
                        return Err(self.unexpected(self.expectation.as_deref()));
                    }
                    let owned = PklString::from(name);
                    self.advance()?;
                    ExprKind::Name(owned)
                }
            },
            Kind::Symbol('[') => {
                return Err(self.unexpected(self.expectation.as_deref()));
            }
            Kind::Eof => return Err(self.unexpected(None)),
            _ => {
                let expected = self.expectation.clone();
                return Err(self.unexpected(expected.as_deref()));
            }
        };
        Ok(Expr { kind, span })
    }
}

fn integer(text: &str, negative: bool, span: Span) -> Result<i64, Diagnostic> {
    let literal = text;
    let cleaned;
    let text = if text.contains('_') {
        cleaned = text.replace('_', "");
        cleaned.as_str()
    } else {
        text
    };
    let (digits, radix) = if let Some(digits) = text.strip_prefix("0x") {
        (digits, 16)
    } else if let Some(digits) = text.strip_prefix("0b") {
        (digits, 2)
    } else if let Some(digits) = text.strip_prefix("0o") {
        (digits, 8)
    } else {
        (text, 10)
    };
    let value = if radix == 10 && !negative && digits.len() <= 18 {
        digits.parse::<i64>().ok()
    } else {
        i128::from_str_radix(digits, radix)
            .ok()
            .and_then(|value| i64::try_from(if negative { -value } else { value }).ok())
    };
    value.ok_or_else(|| {
        Diagnostic::language(
            DiagnosticOrigin::DeferredAstValidation,
            DiagnosticKind::IntegerRange,
            span,
            format!("Int literal `{literal}` is too large."),
        )
    })
}

pub fn parse_module<'a>(source: impl Into<SourceSlice<'a>>) -> Result<Module, Diagnostic> {
    let module = parse_module_for_evaluation(source).map_err(|failure| failure.diagnostic)?;
    if let Some(error) = module.deferred_diagnostics.first() {
        return Err(error.clone());
    }
    Ok(module)
}

/// Fast top-level parser for the pinned `pkl:base` module that skips doc comments
/// and class member bodies (which represent ~96% of `base.pkl` and are only needed
/// when `pkl:reflect` or `ModuleSchema` extraction inspects `pkl:base`).
/// Produces identical top-level declarations, spans, modifiers, annotations, and
/// authored non-class members as `parse_module`.
pub(crate) fn parse_base_top_level(source: &SourceText) -> Result<Module, Diagnostic> {
    let mut parser = Parser::new_with_options(source.entire(), true, true)?;
    let annotations = parser.annotations()?;
    let modifiers = parser.modifiers()?;
    let has_declaration =
        parser.is_name("module") || parser.is_name("extends") || parser.is_name("amends");
    let (declaration, mut initial) = if has_declaration {
        (
            parser.module_declaration(modifiers, annotations, None)?,
            None,
        )
    } else {
        (None, Some((modifiers, annotations, None)))
    };
    let mut members = Vec::new();
    let has_header = initial
        .as_ref()
        .is_some_and(|(modifiers, annotations, documented)| {
            documented.is_some() || !modifiers.is_empty() || !annotations.is_empty()
        });
    if !has_header {
        while parser.is_name("import") {
            members.push(parser.import()?);
            initial = None;
        }
    }
    members.extend(parser.member_list(MemberContext::Module, initial)?);
    Ok(Module {
        deferred_diagnostics: parser.pending,
        source: source.clone(),
        declaration,
        members,
        folded_integer_spans: parser.folded_integer_spans,
        interpolation_spans: parser.interpolation_spans,
    })
}

/// Syntax errors still precede every AST-building effect. Evaluation preserves
/// deferred AST failures so the shared preparation plan can interleave them
/// with ModuleKey operations in the upstream visitor's order.
pub(crate) fn parse_module_for_evaluation<'a>(
    source: impl Into<SourceSlice<'a>>,
) -> Result<Module, Box<ModuleParseFailure>> {
    let source = source.into();
    // The Java parser commits its partial declaration only after this entire
    // production returns, including lexical lookahead requested by its tokens.
    let prefix: Result<_, Diagnostic> = (|| {
        let mut parser = Parser::new(source)?;
        if parser.token.kind == Kind::Shebang {
            parser.advance()?;
        }
        let documented = parser.doc_comment()?;
        let annotations = parser.annotations()?;
        let modifiers = parser.modifiers()?;
        let has_declaration =
            parser.is_name("module") || parser.is_name("extends") || parser.is_name("amends");
        let (declaration, initial) = if has_declaration {
            (
                parser.module_declaration(modifiers, annotations, documented)?,
                None,
            )
        } else {
            (None, Some((modifiers, annotations, documented)))
        };
        Ok((parser, declaration, initial))
    })();
    let (mut parser, declaration, mut initial) =
        prefix.map_err(|diagnostic| ModuleParseFailure::new(diagnostic, source, None))?;
    let members: Result<_, Diagnostic> = (|| {
        let mut members = Vec::new();
        let has_header = initial
            .as_ref()
            .is_some_and(|(modifiers, annotations, documented)| {
                documented.is_some() || !modifiers.is_empty() || !annotations.is_empty()
            });
        if has_header && parser.is_name("import") {
            return Err(Diagnostic::language(
                DiagnosticOrigin::Parser,
                DiagnosticKind::Syntax,
                parser.token.span,
                "Imports cannot have doc comments, annotations or modifiers.",
            ));
        }
        if has_header && parser.token.kind == Kind::Eof {
            return Err(Diagnostic::language(
                DiagnosticOrigin::Parser,
                DiagnosticKind::Syntax,
                parser.token.span,
                "Unexpected end of file.",
            ));
        }
        if !has_header {
            while parser.is_name("import") {
                members.push(parser.import()?);
                initial = None;
            }
        }
        members.extend(parser.member_list(MemberContext::Module, initial)?);
        Ok(members)
    })();
    let members = match members {
        Ok(members) => members,
        Err(diagnostic) => {
            return Err(ModuleParseFailure::new(diagnostic, source, declaration));
        }
    };
    for error in &mut parser.pending {
        error.module_name = declaration
            .as_ref()
            .and_then(|declaration| declaration.name.as_ref())
            .map(|name| Box::new(PklString::join(name, ".")));
    }
    Ok(Module {
        deferred_diagnostics: parser.pending,
        source: SourceText::from(source.to_pkl_string()),
        declaration,
        members,
        folded_integer_spans: parser.folded_integer_spans,
        interpolation_spans: parser.interpolation_spans,
    })
}

/// Expression parser metadata is retained for signed-number and interpolation diagnostics.
#[derive(Clone, Debug)]
pub(crate) struct ParsedExpression {
    pub expression: Expr,
    pub deferred_diagnostics: Vec<Diagnostic>,
    pub folded_integer_spans: std::collections::BTreeMap<Span, Span>,
    pub interpolation_spans: std::collections::BTreeMap<Span, Span>,
}

pub fn parse_expression(source: &str) -> Result<Expr, Diagnostic> {
    parse_expression_with_metadata(source).map(|parsed| parsed.expression)
}

pub(crate) fn parse_expression_source(source: SourceSlice<'_>) -> Result<Expr, Diagnostic> {
    let parsed = parse_expression_for_evaluation(source)?;
    if let Some(error) = parsed.deferred_diagnostics.first() {
        return Err(error.clone());
    }
    Ok(parsed.expression)
}

pub(crate) fn parse_expression_with_metadata(source: &str) -> Result<ParsedExpression, Diagnostic> {
    let parsed = parse_expression_for_evaluation(source)?;
    if let Some(error) = parsed.deferred_diagnostics.first() {
        return Err(error.clone());
    }
    Ok(parsed)
}

pub(crate) fn parse_expression_for_evaluation<'a>(
    source: impl Into<SourceSlice<'a>>,
) -> Result<ParsedExpression, Diagnostic> {
    parse_expression_with_preamble(source, 0)
}

pub(crate) fn parse_expression_with_preamble<'a>(
    source: impl Into<SourceSlice<'a>>,
    preamble_len: usize,
) -> Result<ParsedExpression, Diagnostic> {
    let source = source.into();
    let mut lexer = Lexer {
        source,
        cursor: preamble_len,
        string_errors: Default::default(),
        skip_doc_comments: false,
    };
    let (token, gap) = Parser::read_token(&mut lexer, false, false)?;
    let mut parser = Parser {
        lexer,
        token,
        gap,
        depth: 0,
        previous_end: preamble_len,
        expectation: None,
        expressions: 0,
        pending: Vec::new(),
        member_path: Vec::new(),
        entry_counts: crate::heap::FastMap::default(),
        entry_counts_undo: None,
        folded_integer_spans: std::collections::BTreeMap::new(),
        interpolation_spans: std::collections::BTreeMap::new(),
        skip_class_bodies: false,
        type_arg_candidates: None,
        failed_type_arg_attempts: std::collections::BTreeSet::new(),
        speculative_token_count: 0,
        is_speculative_parse: false,
    };
    let expression = parser.expression(0)?;
    if parser.token.kind != Kind::Eof {
        return Err(parser.unexpected(Some("end of file")));
    }
    Ok(ParsedExpression {
        expression,
        deferred_diagnostics: parser.pending,
        folded_integer_spans: parser.folded_integer_spans,
        interpolation_spans: parser.interpolation_spans,
    })
}

/// A single top-level item parsed from interactive Pkl REPL input (`ParserImpl.parseReplInput`).
#[derive(Clone, Debug)]
pub enum ReplItem {
    Import {
        member: Member,
        span: Span,
    },
    ModuleDecl {
        declaration: ModuleDeclaration,
        span: Span,
    },
    Class {
        member: Member,
        span: Span,
    },
    TypeAlias {
        member: Member,
        span: Span,
    },
    Method {
        member: Member,
        span: Span,
    },
    Property {
        member: Member,
        span: Span,
    },
    Expr {
        expr: Expr,
        span: Span,
    },
}

impl ReplItem {
    pub fn span(&self) -> Span {
        match self {
            Self::Import { span, .. }
            | Self::ModuleDecl { span, .. }
            | Self::Class { span, .. }
            | Self::TypeAlias { span, .. }
            | Self::Method { span, .. }
            | Self::Property { span, .. }
            | Self::Expr { span, .. } => *span,
        }
    }
}

/// Parsed REPL input sequence retaining deferred diagnostics and span tables.
#[derive(Clone, Debug)]
pub struct ParsedReplInput {
    pub items: Vec<ReplItem>,
    pub deferred_diagnostics: Vec<Diagnostic>,
    pub folded_integer_spans: std::collections::BTreeMap<Span, Span>,
    pub interpolation_spans: std::collections::BTreeMap<Span, Span>,
}

fn repl_header_span(
    doc_comment: &Option<DocComment>,
    annotations: &[Expr],
    modifiers: &[Modifier],
) -> Option<Span> {
    if let Some(doc) = doc_comment
        && let (Some(first), Some(last)) = (doc.sections.first(), doc.sections.last())
    {
        return Some(Span::new(first.start, last.end));
    }
    if let Some(first) = annotations.first() {
        return Some(first.span);
    }
    if let Some(first) = modifiers.first() {
        return Some(first.span);
    }
    None
}

fn ensure_empty_repl_headers(
    doc_comment: &Option<DocComment>,
    annotations: &[Expr],
    modifiers: &[Modifier],
    fallback_span: Span,
    kind: &str,
) -> Result<(), Diagnostic> {
    if let Some(span) = repl_header_span(doc_comment, annotations, modifiers) {
        return Err(Diagnostic::language(
            DiagnosticOrigin::Parser,
            DiagnosticKind::Syntax,
            span,
            format!("{kind} cannot have doc comments, annotations or modifiers."),
        ));
    }
    let _ = fallback_span;
    Ok(())
}

/// Parses a sequence of REPL declarations and expressions following Pkl 0.32.0
/// `ParserImpl.parseReplInput` (`ParserImpl.java:159-203`).
pub fn parse_repl_input<'a>(
    source: impl Into<SourceSlice<'a>>,
) -> Result<ParsedReplInput, Diagnostic> {
    let mut parser = Parser::new(source)?;
    let mut items = Vec::new();
    while parser.token.kind != Kind::Eof {
        let doc_comment = parser.doc_comment()?;
        let annotations = parser.annotations()?;
        let modifiers = parser.modifiers()?;
        let item_start = repl_header_span(&doc_comment, &annotations, &modifiers)
            .map_or(parser.token.span.start, |s| s.start);

        if parser.is_name("import") {
            ensure_empty_repl_headers(
                &doc_comment,
                &annotations,
                &modifiers,
                parser.token.span,
                "Imports",
            )?;
            let member = parser.import()?;
            let span = Span::new(item_start, parser.previous_end);
            items.push(ReplItem::Import { member, span });
        } else if parser.is_name("module") || parser.is_name("amends") || parser.is_name("extends")
        {
            let declaration = parser
                .module_declaration(modifiers, annotations, doc_comment)?
                .expect("module/amends/extends always produces ModuleDeclaration");
            let span = Span::new(item_start, parser.previous_end);
            items.push(ReplItem::ModuleDecl { declaration, span });
        } else if parser.is_name("class") {
            let member = parser.member(
                MemberContext::Module,
                Some((modifiers, annotations, doc_comment)),
            )?;
            let span = Span::new(item_start, parser.previous_end);
            items.push(ReplItem::Class { member, span });
        } else if parser.is_name("typealias") {
            let member = parser.member(
                MemberContext::Module,
                Some((modifiers, annotations, doc_comment)),
            )?;
            let span = Span::new(item_start, parser.previous_end);
            items.push(ReplItem::TypeAlias { member, span });
        } else if parser.is_name("function") {
            let member = parser.member(
                MemberContext::Module,
                Some((modifiers, annotations, doc_comment)),
            )?;
            let span = Span::new(item_start, parser.previous_end);
            items.push(ReplItem::Method { member, span });
        } else {
            let is_ident = matches!(parser.token.kind, Kind::QuotedName(_))
                || (matches!(parser.token.kind, Kind::Name)
                    && !is_keyword(parser.token_str())
                    && parser.token_str() != "_");
            if is_ident {
                let (next, _) = Parser::read_token(&mut parser.lexer.clone(), false, false)?;
                let is_property = matches!(next.kind, Kind::Symbol(':' | '=' | '{'));
                if is_property {
                    let member = parser.member(
                        MemberContext::Module,
                        Some((modifiers, annotations, doc_comment)),
                    )?;
                    let span = Span::new(item_start, parser.previous_end);
                    items.push(ReplItem::Property { member, span });
                    continue;
                }
            }
            ensure_empty_repl_headers(
                &doc_comment,
                &annotations,
                &modifiers,
                parser.token.span,
                "Expressions",
            )?;
            let expr = parser.expression(0)?;
            let span = Span::new(item_start, parser.previous_end);
            items.push(ReplItem::Expr { expr, span });
        }
    }
    Ok(ParsedReplInput {
        items,
        deferred_diagnostics: parser.pending,
        folded_integer_spans: parser.folded_integer_spans,
        interpolation_spans: parser.interpolation_spans,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_identifiers_render_code_points_while_lexing_utf16_units() {
        for name in ["value", "$", "_name", "α\u{301}", "a\u{200d}", "\u{10400}"] {
            assert!(is_regular_identifier(name), "{name:?}");
        }
        for name in ["", "_", "class", "unknown", "read", "case", "1value", "a-b"] {
            assert!(!is_regular_identifier(name), "{name:?}");
        }
        assert!(parse_module("`\u{10400}` = 1").is_ok());
        let error = parse_module("\u{10400} = 1").unwrap_err();
        // The same Java message has a replacement byte in UTF8 and retains
        // D801 in UTF16. Compare both complete channels from the actual oracle.
        assert_eq!(
            error.message.to_java_utf8().as_bytes(),
            b"Invalid identifier `?`."
        );
        assert_eq!(
            error.message.to_java_utf8().as_bytes(),
            include_bytes!(
                "../tests/fixtures/m2-supplementary-identifier/parser/error.message.bin"
            )
        );
        assert_eq!(
            error
                .message
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>(),
            include_bytes!(
                "../tests/fixtures/m2-supplementary-identifier/parser/error.message.code-units.bin"
            )
        );
    }
}
