//! Lossless generic CST nodes mirroring `org.pkl.parser.syntax.generic.{Node, NodeType, FullSpan}`.

use crate::FullSpan;

impl FullSpan {
    pub const ZERO: Self = Self {
        char_index: 0,
        length: 0,
        line_begin: 0,
        col_begin: 0,
        line_end: 0,
        col_end: 0,
    };

    pub(crate) const fn end_with(self, end: Self) -> Self {
        Self {
            char_index: self.char_index,
            length: end
                .char_index
                .saturating_sub(self.char_index)
                .saturating_add(end.length),
            line_begin: self.line_begin,
            col_begin: self.col_begin,
            line_end: end.line_end,
            col_end: end.col_end,
        }
    }

    pub(crate) const fn is_same_line(self, other: Self) -> bool {
        self.line_end == other.line_begin
    }

    pub(crate) const fn stop_span(self) -> Self {
        Self {
            char_index: (self.char_index + self.length).saturating_sub(1),
            length: 1,
            line_begin: self.line_end,
            col_begin: self.col_end,
            line_end: self.line_end,
            col_end: self.col_end,
        }
    }
}

macro_rules! define_node_types {
    ($( $variant:ident => $name:literal ),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum NodeType {
            $( $variant, )+
        }

        impl NodeType {
            pub const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $name, )+
                }
            }

            pub fn parse(name: &str) -> Option<Self> {
                match name {
                    $( $name => Some(Self::$variant), )+
                    _ => None,
                }
            }
        }
    };
}

define_node_types! {
    Shebang => "shebang",
    // affixes
    LineComment => "line_comment",
    BlockComment => "block_comment",
    Semicolon => "semicolon",

    // terminals: keywords
    AmendsKeyword => "amends_keyword",
    AsKeyword => "as_keyword",
    ClassKeyword => "class_keyword",
    ElseKeyword => "else_keyword",
    ExtendsKeyword => "extends_keyword",
    ForKeyword => "for_keyword",
    FunctionKeyword => "function_keyword",
    IfKeyword => "if_keyword",
    ImportKeyword => "import_keyword",
    ImportStarKeyword => "import_star_keyword",
    InKeyword => "in_keyword",
    LetKeyword => "let_keyword",
    ModuleKeyword => "module_keyword",
    NewKeyword => "new_keyword",
    OutKeyword => "out_keyword",
    ReadKeyword => "read_keyword",
    ReadQuestionKeyword => "read_question_keyword",
    ReadStarKeyword => "read_star_keyword",
    SuperKeyword => "super_keyword",
    ThrowKeyword => "throw_keyword",
    TraceKeyword => "trace_keyword",
    TypealiasKeyword => "typealias_keyword",
    WhenKeyword => "when_keyword",

    // terminals: punctuation
    Arrow => "arrow",
    Assign => "assign",
    At => "at",
    Colon => "colon",
    Comma => "comma",
    Dot => "dot",
    Gt => "gt",
    LBrace => "lbrace",
    LBrack => "lbrack",
    LParen => "lparen",
    LPred => "lpred",
    Lt => "lt",
    Minus => "minus",
    Not => "not",
    QSpread => "qspread",
    Question => "question",
    RBrace => "rbrace",
    RBrack => "rbrack",
    RParen => "rparen",
    Spread => "spread",
    Star => "star",
    Underscore => "underscore",
    Union => "union",

    // terminals: string delimiters
    InterpolationStart => "interpolation_start",
    StringStart => "string_start",
    StringMultiStart => "string_multi_start",
    StringEnd => "string_end",

    Module => "module",
    DocComment => "doc_comment",
    DocCommentLine => "doc_comment_line",
    Modifier => "modifier",
    ModifierList => "modifier_list",
    AmendsClause => "amends_clause",
    ExtendsClause => "extends_clause",
    ModuleDeclaration => "module_declaration",
    ModuleDefinition => "module_definition",
    Annotation => "annotation",
    Identifier => "identifier",
    QualifiedIdentifier => "qualified_identifier",
    Import => "import",
    ImportAlias => "import_alias",
    ImportList => "import_list",
    Typealias => "typealias",
    TypealiasHeader => "typealias_header",
    TypealiasBody => "typealias_body",
    Class => "class",
    ClassHeader => "class_header",
    ClassHeaderExtends => "class_header_extends",
    ClassBody => "class_body",
    ClassBodyElements => "class_body_elements",
    ClassMethod => "class_method",
    MethodHeader => "method_header",
    MethodBody => "method_body",
    ClassProperty => "class_property",
    ClassPropertyHeader => "class_property_header",
    ClassPropertyHeaderBegin => "class_property_header_begin",
    ClassPropertyBody => "class_property_body",
    ObjectBody => "object_body",
    ObjectMemberElements => "object_member_elements",
    Parameter => "parameter",
    TypeAnnotation => "type_annotation",
    ParameterList => "parameter_list",
    ParameterListElements => "parameter_list_elements",
    TypeParameterList => "type_parameter_list",
    TypeParameterListElements => "type_parameter_list_elements",
    ArgumentList => "argument_list",
    ArgumentListElements => "argument_list_elements",
    TypeArgumentList => "type_argument_list",
    TypeArgumentListElements => "type_argument_list_elements",
    ObjectParameterList => "object_parameter_list",
    TypeParameter => "type_parameter",
    StringChars => "string_chars",
    StringConstant => "string_constant",
    Operator => "operator",
    StringNewline => "string_newline",
    StringContinuation => "string_continuation",
    StringEscape => "string_escape",

    // members
    ObjectElement => "object_element",
    ObjectProperty => "object_property",
    ObjectPropertyHeader => "object_property_header",
    ObjectPropertyHeaderBegin => "object_property_header_begin",
    ObjectPropertyBody => "object_property_body",
    ObjectMethod => "object_method",
    MemberPredicate => "member_predicate",
    MemberPredicateHeader => "member_predicate_header",
    ObjectEntry => "object_entry",
    ObjectEntryHeader => "object_entry_header",
    ObjectSpread => "object_spread",
    WhenGenerator => "when_generator",
    WhenGeneratorHeader => "when_generator_header",
    ForGenerator => "for_generator",
    ForGeneratorHeader => "for_generator_header",
    ForGeneratorHeaderDefinition => "for_generator_header_definition",
    ForGeneratorHeaderDefinitionHeader => "for_generator_header_definition_header",

    // expressions
    ThisExpr => "this_expr",
    OuterExpr => "outer_expr",
    ModuleExpr => "module_expr",
    NullExpr => "null_expr",
    ThrowExpr => "throw_expr",
    TraceExpr => "trace_expr",
    ImportExpr => "import_expr",
    ReadExpr => "read_expr",
    NewExpr => "new_expr",
    NewHeader => "new_header",
    UnaryMinusExpr => "unary_minus_expr",
    LogicalNotExpr => "logical_not_expr",
    FunctionLiteralExpr => "function_literal_expr",
    FunctionLiteralBody => "function_literal_body",
    ParenthesizedExpr => "parenthesized_expr",
    SuperSubscriptExpr => "super_subscript_expr",
    SuperAccessExpr => "super_access_expr",
    SubscriptExpr => "subscript_expr",
    QualifiedAccessExpr => "qualified_access_expr",
    IfExpr => "if_expr",
    IfHeader => "if_header",
    IfCondition => "if_condition",
    IfConditionExpr => "if_condition_expr",
    IfThenExpr => "if_then_expr",
    IfElseExpr => "if_else_expr",
    LetExpr => "let_expr",
    LetParameterDefinition => "let_parameter_definition",
    LetParameter => "let_parameter",
    BoolLiteralExpr => "bool_literal_expr",
    IntLiteralExpr => "int_literal_expr",
    FloatLiteralExpr => "float_literal_expr",
    SingleLineStringLiteralExpr => "single_line_string_literal_expr",
    MultiLineStringLiteralExpr => "multi_line_string_literal_expr",
    UnqualifiedAccessExpr => "unqualified_access_expr",
    NonNullExpr => "non_null_expr",
    AmendsExpr => "amends_expr",
    BinaryOpExpr => "binary_op_expr",

    // types
    UnknownType => "unknown_type",
    NothingType => "nothing_type",
    ModuleType => "module_type",
    ThisType => "this_type",
    UnionType => "union_type",
    FunctionType => "function_type",
    FunctionTypeParameters => "function_type_parameters",
    ParenthesizedType => "parenthesized_type",
    ParenthesizedTypeElements => "parenthesized_type_elements",
    DeclaredType => "declared_type",
    NullableType => "nullable_type",
    StringLiteralType => "string_literal_type",
    ConstrainedType => "constrained_type",
    ConstrainedTypeConstraint => "constrained_type_constraint",
    ConstrainedTypeElements => "constrained_type_elements",
}

impl NodeType {
    pub const fn is_affix(self) -> bool {
        matches!(
            self,
            Self::LineComment | Self::BlockComment | Self::Semicolon
        )
    }

    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::AmendsKeyword
                | Self::AsKeyword
                | Self::ClassKeyword
                | Self::ElseKeyword
                | Self::ExtendsKeyword
                | Self::ForKeyword
                | Self::FunctionKeyword
                | Self::IfKeyword
                | Self::ImportKeyword
                | Self::ImportStarKeyword
                | Self::InKeyword
                | Self::LetKeyword
                | Self::ModuleKeyword
                | Self::NewKeyword
                | Self::OutKeyword
                | Self::ReadKeyword
                | Self::ReadQuestionKeyword
                | Self::ReadStarKeyword
                | Self::SuperKeyword
                | Self::ThrowKeyword
                | Self::TraceKeyword
                | Self::TypealiasKeyword
                | Self::WhenKeyword
                | Self::Arrow
                | Self::Assign
                | Self::At
                | Self::Colon
                | Self::Comma
                | Self::Dot
                | Self::Gt
                | Self::LBrace
                | Self::LBrack
                | Self::LParen
                | Self::LPred
                | Self::Lt
                | Self::Minus
                | Self::Not
                | Self::QSpread
                | Self::Question
                | Self::RBrace
                | Self::RBrack
                | Self::RParen
                | Self::Spread
                | Self::Star
                | Self::Underscore
                | Self::Union
                | Self::InterpolationStart
                | Self::StringStart
                | Self::StringMultiStart
                | Self::StringEnd
                | Self::StringChars
        )
    }

    pub const fn is_expression(self) -> bool {
        matches!(
            self,
            Self::ThisExpr
                | Self::OuterExpr
                | Self::ModuleExpr
                | Self::NullExpr
                | Self::ThrowExpr
                | Self::TraceExpr
                | Self::ImportExpr
                | Self::ReadExpr
                | Self::NewExpr
                | Self::UnaryMinusExpr
                | Self::LogicalNotExpr
                | Self::FunctionLiteralExpr
                | Self::ParenthesizedExpr
                | Self::SuperSubscriptExpr
                | Self::SuperAccessExpr
                | Self::SubscriptExpr
                | Self::QualifiedAccessExpr
                | Self::IfExpr
                | Self::LetExpr
                | Self::BoolLiteralExpr
                | Self::IntLiteralExpr
                | Self::FloatLiteralExpr
                | Self::SingleLineStringLiteralExpr
                | Self::MultiLineStringLiteralExpr
                | Self::UnqualifiedAccessExpr
                | Self::NonNullExpr
                | Self::AmendsExpr
                | Self::BinaryOpExpr
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Node {
    pub kind: NodeType,
    pub span: FullSpan,
    pub children: Vec<Node>,
    pub text: Option<String>,
}

impl Clone for Node {
    fn clone(&self) -> Self {
        enum Work<'a> {
            Visit(&'a Node),
            Finish {
                kind: NodeType,
                span: FullSpan,
                text: Option<String>,
                start: usize,
            },
        }
        let mut work = vec![Work::Visit(self)];
        let mut out: Vec<Node> = Vec::new();
        while let Some(task) = work.pop() {
            match task {
                Work::Visit(node) => {
                    if node.children.is_empty() {
                        out.push(Node {
                            kind: node.kind,
                            span: node.span,
                            children: Vec::new(),
                            text: node.text.clone(),
                        });
                    } else {
                        work.push(Work::Finish {
                            kind: node.kind,
                            span: node.span,
                            text: node.text.clone(),
                            start: out.len(),
                        });
                        work.extend(node.children.iter().rev().map(Work::Visit));
                    }
                }
                Work::Finish {
                    kind,
                    span,
                    text,
                    start,
                } => {
                    let children = out.split_off(start);
                    out.push(Node {
                        kind,
                        span,
                        children,
                        text,
                    });
                }
            }
        }
        out.pop().expect("cloned Node")
    }
}

impl Node {
    pub fn leaf(kind: NodeType, span: FullSpan) -> Self {
        Self {
            kind,
            span,
            children: Vec::new(),
            text: None,
        }
    }

    pub fn with_span(kind: NodeType, span: FullSpan, children: Vec<Node>) -> Self {
        Self {
            kind,
            span,
            children,
            text: None,
        }
    }

    pub fn from_children(kind: NodeType, children: Vec<Node>) -> Self {
        assert!(!children.is_empty(), "No children or span given for node");
        let first = children[0].span;
        let last = children[children.len() - 1].span;
        Self {
            kind,
            span: first.end_with(last),
            children,
            text: None,
        }
    }

    pub fn set_text(&mut self, text: String) {
        self.text = Some(text);
    }

    /// Returns the node's own stored text if present, otherwise slices `source`
    /// by `self.span`. Returns `None` if `self.span` is out of bounds for `source`.
    pub fn try_text(&self, source: &[u16]) -> Option<String> {
        if let Some(text) = &self.text {
            return Some(text.clone());
        }
        let end = self.span.char_index.checked_add(self.span.length)?;
        let slice = source.get(self.span.char_index..end)?;
        Some(String::from_utf16_lossy(slice))
    }

    pub fn text(&self, source: &[u16]) -> String {
        if let Some(text) = &self.text {
            return text.clone();
        }
        String::from_utf16_lossy(
            &source[self.span.char_index..self.span.char_index + self.span.length],
        )
    }

    /// Clone `self` with text materialized on every leaf node and every
    /// `StringConstant` node, matching `SyntaxNodes.materializeText` so the
    /// subtree can be formatted without retaining the original source buffer.
    pub fn clone_materialized(&self, source: &[u16]) -> Self {
        let mut cloned = self.clone();
        let mut stack = vec![&mut cloned];
        while let Some(node) = stack.pop() {
            if node.text.is_none()
                && (node.children.is_empty() || node.kind == NodeType::StringConstant)
            {
                node.text = node.try_text(source);
            }
            for child in &mut node.children {
                stack.push(child);
            }
        }
        cloned
    }

    pub(crate) fn find_child_by_type(&self, kind: NodeType) -> Option<&Node> {
        self.children.iter().find(|child| child.kind == kind)
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let mut stack = std::mem::take(&mut self.children);
        while let Some(mut child) = stack.pop() {
            stack.extend(std::mem::take(&mut child.children));
        }
    }
}
