//! Backing runtime implementation for Pkl 0.33.0's `pkl:syntax` module (#1835).
//!
//! Mirrors `org.pkl.core.stdlib.syntax.{SyntaxNodes,ParserNodes,NodeNodes,FormattingRendererNodes}`
//! and `org.pkl.core.runtime.SyntaxModule`, sharing `pkl-formatter`'s lossless CST parser and
//! canonical formatter across native, Wasm, and N-API targets.

use super::*;
use crate::heap::{CollectionKind, MemberList};
use crate::vm::modules::CachedModule;
use pkl_formatter::cst::{Node as CstNode, NodeType};
use pkl_formatter::{Formatter, FullSpan, GrammarVersion};

const SYNTAX_FACTORY_BASE: usize = usize::MAX - 1300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum FactoryKind {
    Node = 0,
    Span = 1,
    SourceLocation = 2,
}

const FACTORY_KINDS: [FactoryKind; 3] = [
    FactoryKind::Node,
    FactoryKind::Span,
    FactoryKind::SourceLocation,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntaxProp {
    NodeType,
    NodeChildren,
    NodeParent,
    NodeText,
    NodeSpan,
    SpanStart,
    SpanEnd,
    SpanDisplayUri,
    LocationLine,
    LocationColumn,
    LocationDisplayUri,
}

impl FactoryKind {
    fn fields(self) -> &'static [(&'static str, SyntaxProp, u32)] {
        const HIDDEN: u32 = crate::syntax::ModifierKind::Hidden.flag();
        match self {
            Self::Node => &[
                ("type", SyntaxProp::NodeType, 0),
                ("children", SyntaxProp::NodeChildren, 0),
                ("parent", SyntaxProp::NodeParent, HIDDEN),
                ("text", SyntaxProp::NodeText, 0),
                ("span", SyntaxProp::NodeSpan, 0),
            ],
            Self::Span => &[
                ("start", SyntaxProp::SpanStart, 0),
                ("end", SyntaxProp::SpanEnd, 0),
                ("displayUri", SyntaxProp::SpanDisplayUri, 0),
            ],
            Self::SourceLocation => &[
                ("line", SyntaxProp::LocationLine, 0),
                ("column", SyntaxProp::LocationColumn, 0),
                ("displayUri", SyntaxProp::LocationDisplayUri, 0),
            ],
        }
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn builtin_members(
    blocks: &mut Vec<Vec<Instruction>>,
    metadata: &mut Vec<BlockMetadata>,
) -> BTreeMap<usize, Vec<Member>> {
    let mut factories = BTreeMap::new();
    for kind in FACTORY_KINDS {
        let members = kind
            .fields()
            .iter()
            .map(|&(name, prop, flags)| {
                let code = blocks.len();
                blocks.push(vec![Instruction::SyntaxProperty(prop), Instruction::Return]);
                metadata.push(BlockMetadata {
                    spans: vec![None; 2],
                    ..Default::default()
                });
                Member {
                    flags,
                    entry: false,
                    name: name.into(),
                    code,
                    local: false,
                    method: false,
                    ty: None,
                    type_span: None,
                    constant: false,
                    fixed: false,
                }
            })
            .collect();
        factories.insert(SYNTAX_FACTORY_BASE - kind as usize, members);
    }
    factories
}

/// Extra storage backing a `pkl:syntax` `Node`, `Span`, or `SourceLocation`.
#[derive(Clone, Debug)]
pub(crate) enum SyntaxObjectData {
    ParsedNode(ParsedNodeData),
    Span {
        span: FullSpan,
        source_uri: Option<PklString>,
    },
    SourceLocation {
        line: usize,
        column: usize,
        source_uri: Option<PklString>,
    },
}

impl SyntaxObjectData {
    pub(crate) fn parent_vm(&self) -> Option<ObjectId> {
        match self {
            Self::ParsedNode(data) => data.parent_vm,
            Self::Span { .. } | Self::SourceLocation { .. } => None,
        }
    }
}

/// Extra storage backing a Pkl `Node` parsed from source (`SyntaxNodes.NodeData`).
/// Holds the immutable root `Arc<CstNode>` plus a compact child-index path so
/// traversing children never clones subtrees.
#[derive(Clone, Debug)]
pub(crate) struct ParsedNodeData {
    pub(crate) root: Arc<CstNode>,
    pub(crate) path: Vec<u32>,
    pub(crate) source: Arc<Vec<u16>>,
    pub(crate) source_uri: Option<PklString>,
    pub(crate) parent_vm: Option<ObjectId>,
}

impl ParsedNodeData {
    fn cst_node(&self) -> &CstNode {
        let mut cur = self.root.as_ref();
        for &idx in &self.path {
            cur = &cur.children[idx as usize];
        }
        cur
    }

    fn child(&self, index: usize, parent_vm: ObjectId) -> Self {
        let mut path = Vec::with_capacity(self.path.len() + 1);
        path.extend_from_slice(&self.path);
        path.push(index as u32);
        Self {
            root: self.root.clone(),
            path,
            source: self.source.clone(),
            source_uri: self.source_uri.clone(),
            parent_vm: Some(parent_vm),
        }
    }

    fn with_parent(&self, parent_vm: Option<ObjectId>) -> Self {
        Self {
            root: self.root.clone(),
            path: self.path.clone(),
            source: self.source.clone(),
            source_uri: self.source_uri.clone(),
            parent_vm,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    // Parser
    ParseModule,
    ParseModuleOrNull,
    ParseExpression,
    ParseExpressionOrNull,
    // FormattingRenderer
    RenderValue,
    // Node
    Fold,
    FindChild,
    FindChildOrNull,
    FindChildren,
    FindChildOfType,
    FindChildOfTypeOrNull,
    FindChildrenOfType,
    ReplaceChild,
    ReplaceChildren,
    ReplaceChildOfType,
    ReplaceChildrenOfType,
    FindParent,
    FindParentOrNull,
    FindParentOfType,
    FindParentOfTypeOrNull,
    FindParents,
    HasParent,
    HasParentOfType,
}

impl Operation {
    pub(crate) fn method_binding(member: &PklString) -> Option<Self> {
        match member.as_str()? {
            "#Parser.parseModule" => Some(Self::ParseModule),
            "#Parser.parseModuleOrNull" => Some(Self::ParseModuleOrNull),
            "#Parser.parseExpression" => Some(Self::ParseExpression),
            "#Parser.parseExpressionOrNull" => Some(Self::ParseExpressionOrNull),
            "#FormattingRenderer.renderValue" => Some(Self::RenderValue),
            "#Node.fold" => Some(Self::Fold),
            "#Node.findChild" => Some(Self::FindChild),
            "#Node.findChildOrNull" => Some(Self::FindChildOrNull),
            "#Node.findChildren" => Some(Self::FindChildren),
            "#Node.findChildOfType" => Some(Self::FindChildOfType),
            "#Node.findChildOfTypeOrNull" => Some(Self::FindChildOfTypeOrNull),
            "#Node.findChildrenOfType" => Some(Self::FindChildrenOfType),
            "#Node.replaceChild" => Some(Self::ReplaceChild),
            "#Node.replaceChildren" => Some(Self::ReplaceChildren),
            "#Node.replaceChildOfType" => Some(Self::ReplaceChildOfType),
            "#Node.replaceChildrenOfType" => Some(Self::ReplaceChildrenOfType),
            "#Node.findParent" => Some(Self::FindParent),
            "#Node.findParentOrNull" => Some(Self::FindParentOrNull),
            "#Node.findParentOfType" => Some(Self::FindParentOfType),
            "#Node.findParentOfTypeOrNull" => Some(Self::FindParentOfTypeOrNull),
            "#Node.findParents" => Some(Self::FindParents),
            "#Node.hasParent" => Some(Self::HasParent),
            "#Node.hasParentOfType" => Some(Self::HasParentOfType),
            _ => None,
        }
    }
}

#[derive(Clone)]
enum Matcher {
    Predicate(ObjectId),
    NodeType(PklString),
}

impl Matcher {
    fn roots(&self, roots: &mut Vec<Value>) {
        if let Self::Predicate(func) = self {
            roots.push(Value::Function(*func));
        }
    }
}

#[derive(Clone, Copy)]
enum SearchMode {
    First { throw_if_missing: bool },
    All,
    Has,
}

#[derive(Clone)]
enum ReplaceItem {
    Keep(ObjectId),
    Rebuilt {
        basis: ObjectId,
        children: Vec<ReplaceItem>,
    },
}

impl ReplaceItem {
    fn roots(&self, roots: &mut Vec<Value>) {
        let mut stack = vec![self];
        while let Some(item) = stack.pop() {
            match item {
                Self::Keep(id) => roots.push(Value::Object(*id)),
                Self::Rebuilt { basis, children } => {
                    roots.push(Value::Object(*basis));
                    stack.extend(children.iter());
                }
            }
        }
    }
}

#[derive(Clone)]
struct ReplaceFrame {
    basis: ObjectId,
    children: Vec<ObjectId>,
    index: usize,
    modified: Option<Vec<ReplaceItem>>,
}

impl ReplaceFrame {
    fn roots(&self, roots: &mut Vec<Value>) {
        roots.push(Value::Object(self.basis));
        for &c in &self.children {
            roots.push(Value::Object(c));
        }
        if let Some(items) = &self.modified {
            for item in items {
                item.roots(roots);
            }
        }
    }
}

#[derive(Clone)]
enum ReplacePhase {
    ReadChildren { node: ObjectId },
    MatchChild { child: ObjectId },
    ApplyReplacer { child: ObjectId },
}

impl ReplacePhase {
    fn roots(&self, roots: &mut Vec<Value>) {
        match self {
            Self::ReadChildren { node } => roots.push(Value::Object(*node)),
            Self::MatchChild { child } | Self::ApplyReplacer { child } => {
                roots.push(Value::Object(*child));
            }
        }
    }
}

#[derive(Clone)]
enum RebuildFrame {
    Reparent {
        node: ObjectId,
        parent: Option<ObjectId>,
        reading_children: bool,
    },
    Build {
        result: ObjectId,
        items: Vec<ReplaceItem>,
        index: usize,
        built_children: Vec<Value>,
    },
}

impl RebuildFrame {
    fn roots(&self, roots: &mut Vec<Value>) {
        match self {
            Self::Reparent { node, parent, .. } => {
                roots.push(Value::Object(*node));
                if let Some(p) = parent {
                    roots.push(Value::Object(*p));
                }
            }
            Self::Build {
                result,
                items,
                built_children,
                ..
            } => {
                roots.push(Value::Object(*result));
                for item in items {
                    item.roots(roots);
                }
                roots.extend(built_children.iter().cloned());
            }
        }
    }
}

#[derive(Clone)]
struct ConvertFrame {
    node_vm: ObjectId,
    fallback_span: FullSpan,
    step: u8,
    node_type: Option<NodeType>,
    span_obj: Option<ObjectId>,
    start_obj: Option<ObjectId>,
    end_obj: Option<ObjectId>,
    line_begin: usize,
    col_begin: usize,
    line_end: usize,
    col_end: usize,
    span: FullSpan,
    child_vms: Vec<ObjectId>,
    child_index: usize,
    children: Vec<CstNode>,
}

impl ConvertFrame {
    fn new(node_vm: ObjectId, fallback_span: FullSpan) -> Self {
        Self {
            node_vm,
            fallback_span,
            step: 0,
            node_type: None,
            span_obj: None,
            start_obj: None,
            end_obj: None,
            line_begin: 0,
            col_begin: 0,
            line_end: 0,
            col_end: 0,
            span: FullSpan::ZERO,
            child_vms: Vec::new(),
            child_index: 0,
            children: Vec::new(),
        }
    }

    fn roots(&self, roots: &mut Vec<Value>) {
        roots.push(Value::Object(self.node_vm));
        if let Some(s) = self.span_obj {
            roots.push(Value::Object(s));
        }
        if let Some(s) = self.start_obj {
            roots.push(Value::Object(s));
        }
        if let Some(e) = self.end_obj {
            roots.push(Value::Object(e));
        }
        for &c in &self.child_vms {
            roots.push(Value::Object(c));
        }
    }
}

#[derive(Clone)]
enum SyntaxTask {
    /// Awaiting async Host `FrameTransformer` result already pushed on stack.
    AwaitDisplayUri,
    /// Reading `text` then `uri` from a `Resource` passed to `Parser.parse*`.
    ParseResource {
        resource: ObjectId,
        is_expr: bool,
        or_null: bool,
        step: u8,
        text: Option<PklString>,
    },
    /// `FormattingRenderer.renderValue(node)`
    RenderValue {
        renderer: ObjectId,
        root_vm: ObjectId,
        grammar_version: Option<GrammarVersion>,
        root_type_name: Option<PklString>,
        stack: Vec<ConvertFrame>,
        last_node: Option<CstNode>,
    },
    /// `Node.fold(initial, operator)`
    Fold {
        pending: Vec<ObjectId>,
        operator: ObjectId,
        acc: Value,
        current: Option<ObjectId>,
        phase: u8, // 0 = pop next & call operator, 1 = received acc -> read children, 2 = received children
    },
    /// `Node.findChild*` / `Node.findChildren*`
    FindChild {
        pending: Vec<ObjectId>,
        matcher: Matcher,
        mode: SearchMode,
        matches: Vec<Value>,
        current: Option<ObjectId>,
        phase: u8, // 0 = awaiting initial children, 1 = next node, 2 = awaiting match, 3 = awaiting node children
    },
    /// `Node.findParent*` / `Node.hasParent*`
    FindParent {
        matcher: Matcher,
        mode: SearchMode,
        matches: Vec<Value>,
        current: Option<ObjectId>,
        phase: u8, // 0 = awaiting parent read, 1 = awaiting match
    },
    /// `Node.replaceChild*` / `Node.replaceChildren*` (Phase 1: DFS search + Phase 2: rebuild)
    Replace {
        root: ObjectId,
        matcher: Matcher,
        first_only: bool,
        replacer: ObjectId,
        done: bool,
        search_frames: Vec<ReplaceFrame>,
        phase: Option<ReplacePhase>,
        rebuild_frames: Vec<RebuildFrame>,
        rebuild_result: Option<ObjectId>,
        in_rebuild: bool,
    },
}

#[derive(Clone)]
pub(super) struct Run {
    task: SyntaxTask,
    awaiting_value: bool,
}

impl Run {
    pub(super) fn roots(&self, roots: &mut Vec<Value>) {
        match &self.task {
            SyntaxTask::AwaitDisplayUri => {}
            SyntaxTask::ParseResource { resource, .. } => {
                roots.push(Value::Object(*resource));
            }
            SyntaxTask::RenderValue {
                renderer,
                root_vm,
                stack,
                ..
            } => {
                roots.push(Value::Object(*renderer));
                roots.push(Value::Object(*root_vm));
                for frame in stack {
                    frame.roots(roots);
                }
            }
            SyntaxTask::Fold {
                pending,
                operator,
                acc,
                current,
                ..
            } => {
                for &id in pending {
                    roots.push(Value::Object(id));
                }
                roots.push(Value::Function(*operator));
                roots.push(acc.clone());
                if let Some(id) = current {
                    roots.push(Value::Object(*id));
                }
            }
            SyntaxTask::FindChild {
                pending,
                matcher,
                matches,
                current,
                ..
            } => {
                for &id in pending {
                    roots.push(Value::Object(id));
                }
                matcher.roots(roots);
                roots.extend(matches.iter().cloned());
                if let Some(id) = current {
                    roots.push(Value::Object(*id));
                }
            }
            SyntaxTask::FindParent {
                matcher,
                matches,
                current,
                ..
            } => {
                matcher.roots(roots);
                roots.extend(matches.iter().cloned());
                if let Some(id) = current {
                    roots.push(Value::Object(*id));
                }
            }
            SyntaxTask::Replace {
                root,
                matcher,
                replacer,
                search_frames,
                phase,
                rebuild_frames,
                rebuild_result,
                ..
            } => {
                roots.push(Value::Object(*root));
                matcher.roots(roots);
                roots.push(Value::Function(*replacer));
                for f in search_frames {
                    f.roots(roots);
                }
                if let Some(p) = phase {
                    p.roots(roots);
                }
                for f in rebuild_frames {
                    f.roots(roots);
                }
                if let Some(id) = rebuild_result {
                    roots.push(Value::Object(*id));
                }
            }
        }
    }
}

fn parser_error(err: pkl_formatter::FormatError) -> RuntimeError {
    let mut runtime_err = RuntimeError::new(ErrorKind::Type, "Could not parse Pkl source.");
    runtime_err.hint = Some(err.to_string().into());
    runtime_err
}

fn cannot_render_syntax_node_error(node_type: &PklString) -> RuntimeError {
    RuntimeError::new(
        ErrorKind::Type,
        PklString::from("Could not render node of type `")
            .concat(node_type)
            .concat(&"` as Pkl source because it is not a well-formed syntax tree.".into()),
    )
}

fn list_object_elements(heap: &Heap, list_id: ObjectId) -> Result<Vec<ObjectId>, RuntimeError> {
    let object = heap.get(list_id)?;
    if let Some(elems) = &object.list_elements {
        let mut out = Vec::with_capacity(elems.len());
        for value in elems {
            out.push(value.as_object()?);
        }
        return Ok(out);
    }
    let members = collections::ordered_members(heap, list_id)?;
    let mut out = Vec::with_capacity(members.len());
    for member in &members {
        let value = collections::cached_render_value(heap, list_id, member)?
            .ok_or_else(|| invalid("strict syntax Node children List value"))?;
        out.push(value.as_object()?);
    }
    Ok(out)
}

impl Vm {
    pub(super) fn cached_syntax_class(&self, name: &str) -> Option<ObjectId> {
        let CachedModule::Value(syntax_mod) = self.modules_stdlib.get("pkl:syntax")? else {
            return None;
        };
        let key = CacheKey {
            entry: false,
            owner: None,
            name: name.into(),
            method: false,
        };
        match self.heap.get(*syntax_mod).ok()?.cache_get_completed(&key) {
            Some(Value::Class(class)) => Some(*class),
            _ => None,
        }
    }

    fn syntax_class(&self, name: &str) -> Result<ObjectId, RuntimeError> {
        self.cached_syntax_class(name)
            .ok_or_else(|| invalid(&format!("pkl:syntax#{name} class is not initialized")))
    }

    fn syntax_factory_members(&self, kind: FactoryKind) -> MemberList {
        MemberList::from(
            self.program.builtin_members[&(SYNTAX_FACTORY_BASE - kind as usize)].clone(),
        )
    }

    fn allocate_parsed_node(&mut self, data: ParsedNodeData) -> Result<ObjectId, RuntimeError> {
        let class = self.syntax_class("Node")?;
        let prototype = self.heap.get_class(class)?.prototype;
        let members = self.syntax_factory_members(FactoryKind::Node);
        Ok(self.heap.allocate(Object {
            parent: Some(prototype),
            instance_class: Some(class),
            members,
            cold: Some(Box::new(crate::heap::ObjectCold {
                syntax_data: Some(Box::new(SyntaxObjectData::ParsedNode(data))),
                ..crate::heap::ObjectCold::default()
            })),
            ..Object::default()
        }))
    }

    fn allocate_span_object(
        &mut self,
        span: FullSpan,
        source_uri: Option<PklString>,
    ) -> Result<ObjectId, RuntimeError> {
        let class = self.syntax_class("Span")?;
        let prototype = self.heap.get_class(class)?.prototype;
        let members = self.syntax_factory_members(FactoryKind::Span);
        Ok(self.heap.allocate(Object {
            parent: Some(prototype),
            instance_class: Some(class),
            members,
            cold: Some(Box::new(crate::heap::ObjectCold {
                syntax_data: Some(Box::new(SyntaxObjectData::Span { span, source_uri })),
                ..crate::heap::ObjectCold::default()
            })),
            ..Object::default()
        }))
    }

    fn allocate_source_location_object(
        &mut self,
        line: usize,
        column: usize,
        source_uri: Option<PklString>,
    ) -> Result<ObjectId, RuntimeError> {
        let class = self.syntax_class("SourceLocation")?;
        let prototype = self.heap.get_class(class)?.prototype;
        let members = self.syntax_factory_members(FactoryKind::SourceLocation);
        Ok(self.heap.allocate(Object {
            parent: Some(prototype),
            instance_class: Some(class),
            members,
            cold: Some(Box::new(crate::heap::ObjectCold {
                syntax_data: Some(Box::new(SyntaxObjectData::SourceLocation {
                    line,
                    column,
                    source_uri,
                })),
                ..crate::heap::ObjectCold::default()
            })),
            ..Object::default()
        }))
    }

    fn allocate_built_node(
        &mut self,
        basis: ObjectId,
        parent: Option<ObjectId>,
    ) -> Result<ObjectId, RuntimeError> {
        let class = self.syntax_class("Node")?;
        let hidden = crate::syntax::ModifierKind::Hidden.flag();
        let members = MemberList::from(vec![
            Member {
                flags: 0,
                entry: false,
                name: "children".into(),
                code: usize::MAX,
                local: false,
                method: false,
                ty: None,
                type_span: None,
                constant: false,
                fixed: false,
            },
            Member {
                flags: hidden,
                entry: false,
                name: "parent".into(),
                code: usize::MAX,
                local: false,
                method: false,
                ty: None,
                type_span: None,
                constant: false,
                fixed: false,
            },
        ]);
        let mut obj = Object {
            parent: Some(basis),
            instance_class: Some(class),
            members,
            ..Object::default()
        };
        obj.member_values.insert(
            CacheKey {
                owner: None,
                name: "parent".into(),
                method: false,
                entry: false,
            },
            parent.map(Value::Object).unwrap_or(Value::Null),
        );
        Ok(self.heap.allocate(obj))
    }

    fn parse_source_into_node(
        &mut self,
        src: &PklString,
        source_uri: Option<PklString>,
        is_expr: bool,
        or_null: bool,
    ) -> Result<Value, RuntimeError> {
        let text = src.to_java_utf8();
        let parsed = if is_expr {
            pkl_formatter::parse_expression_with_source(&text)
        } else {
            pkl_formatter::parse_module_with_source(&text)
        };
        match parsed {
            Ok((root, utf16)) => {
                let data = ParsedNodeData {
                    root: Arc::new(root),
                    path: Vec::new(),
                    source: Arc::new(utf16),
                    source_uri,
                    parent_vm: None,
                };
                Ok(Value::Object(self.allocate_parsed_node(data)?))
            }
            Err(_) if or_null => Ok(Value::Null),
            Err(err) => Err(parser_error(err)),
        }
    }

    fn syntax_args(&self, arity: usize) -> Result<Vec<Value>, RuntimeError> {
        let frame = self
            .frames
            .last()
            .ok_or_else(|| invalid("pkl:syntax call outside frame"))?;
        let start = frame
            .environment
            .locals
            .len()
            .checked_sub(arity)
            .ok_or_else(|| invalid("pkl:syntax argument frame"))?;
        Ok(frame.environment.locals[start..].to_vec())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn begin_syntax_property(&mut self, prop: SyntaxProp) -> Result<(), RuntimeError> {
        let owner = self
            .frames
            .last()
            .and_then(|frame| frame.force.as_ref())
            .map(|force| force.owner)
            .ok_or_else(|| invalid("syntax property without declaration owner"))?;
        let data = self
            .heap
            .get(owner)?
            .syntax_data()
            .cloned()
            .ok_or_else(|| invalid("missing syntax factory payload"))?;
        match (data, prop) {
            (SyntaxObjectData::ParsedNode(nd), SyntaxProp::NodeType) => {
                let name = nd.cst_node().kind.as_str();
                self.stack.push(Value::string(name));
            }
            (SyntaxObjectData::ParsedNode(nd), SyntaxProp::NodeText) => {
                let text = nd.cst_node().text(&nd.source);
                self.stack.push(Value::string(text));
            }
            (SyntaxObjectData::ParsedNode(nd), SyntaxProp::NodeParent) => {
                self.stack
                    .push(nd.parent_vm.map(Value::Object).unwrap_or(Value::Null));
            }
            (SyntaxObjectData::ParsedNode(nd), SyntaxProp::NodeSpan) => {
                let span = nd.cst_node().span;
                let obj = self.allocate_span_object(span, nd.source_uri)?;
                self.stack.push(Value::Object(obj));
            }
            (SyntaxObjectData::ParsedNode(nd), SyntaxProp::NodeChildren) => {
                let child_count = nd.cst_node().children.len();
                if child_count == 0 {
                    let empty = self.empty_strict_collection(CollectionKind::List);
                    self.stack.push(Value::Object(empty));
                } else {
                    let mut child_vals = Vec::with_capacity(child_count);
                    for i in 0..child_count {
                        let child_id = self.allocate_parsed_node(nd.child(i, owner))?;
                        child_vals.push(Value::Object(child_id));
                    }
                    self.stack.extend(child_vals);
                    self.collection_instruction(Instruction::MakeList {
                        length: child_count,
                    })?;
                }
            }
            (SyntaxObjectData::Span { span, source_uri }, SyntaxProp::SpanStart) => {
                let obj = self.allocate_source_location_object(
                    span.line_begin,
                    span.col_begin,
                    source_uri,
                )?;
                self.stack.push(Value::Object(obj));
            }
            (SyntaxObjectData::Span { span, source_uri }, SyntaxProp::SpanEnd) => {
                let obj =
                    self.allocate_source_location_object(span.line_end, span.col_end, source_uri)?;
                self.stack.push(Value::Object(obj));
            }
            (SyntaxObjectData::Span { span, source_uri }, SyntaxProp::SpanDisplayUri) => {
                if let Some(uri) = self.syntax_display_uri(
                    source_uri,
                    span.line_begin,
                    span.col_begin,
                    span.line_end,
                    span.col_end,
                )? {
                    self.stack.push(Value::String(uri));
                } else {
                    self.frames.last_mut().expect("active frame").syntax_run =
                        Some(Box::new(Run {
                            task: SyntaxTask::AwaitDisplayUri,
                            awaiting_value: true,
                        }));
                }
            }
            (SyntaxObjectData::SourceLocation { line, .. }, SyntaxProp::LocationLine) => {
                self.stack.push(Value::Int((line as i64).into()));
            }
            (SyntaxObjectData::SourceLocation { column, .. }, SyntaxProp::LocationColumn) => {
                self.stack.push(Value::Int((column as i64).into()));
            }
            (
                SyntaxObjectData::SourceLocation {
                    line,
                    column,
                    source_uri,
                },
                SyntaxProp::LocationDisplayUri,
            ) => {
                if let Some(uri) =
                    self.syntax_display_uri(source_uri, line, column, line, column)?
                {
                    self.stack.push(Value::String(uri));
                } else {
                    self.frames.last_mut().expect("active frame").syntax_run =
                        Some(Box::new(Run {
                            task: SyntaxTask::AwaitDisplayUri,
                            awaiting_value: true,
                        }));
                }
            }
            _ => return Err(invalid("mismatched syntax factory payload and property")),
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn begin_syntax_call(&mut self, operation: Operation) -> Result<(), RuntimeError> {
        match operation {
            Operation::ParseModule
            | Operation::ParseModuleOrNull
            | Operation::ParseExpression
            | Operation::ParseExpressionOrNull => {
                let is_expr = matches!(
                    operation,
                    Operation::ParseExpression | Operation::ParseExpressionOrNull
                );
                let or_null = matches!(
                    operation,
                    Operation::ParseModuleOrNull | Operation::ParseExpressionOrNull
                );
                let args = self.syntax_args(1)?;
                match &args[0] {
                    Value::String(src) => {
                        let res = self.parse_source_into_node(src, None, is_expr, or_null)?;
                        self.stack.push(res);
                    }
                    Value::Object(resource) => {
                        self.frames.last_mut().expect("active frame").syntax_run =
                            Some(Box::new(Run {
                                task: SyntaxTask::ParseResource {
                                    resource: *resource,
                                    is_expr,
                                    or_null,
                                    step: 0,
                                    text: None,
                                },
                                awaiting_value: false,
                            }));
                    }
                    _ => return Err(invalid("syntax.Parser argument must be String or Resource")),
                }
            }
            Operation::RenderValue => {
                let renderer = self.this_receiver()?.as_object()?;
                let args = self.syntax_args(1)?;
                let root_vm = args[0].as_object()?;
                self.frames.last_mut().expect("active frame").syntax_run = Some(Box::new(Run {
                    task: SyntaxTask::RenderValue {
                        renderer,
                        root_vm,
                        grammar_version: None,
                        root_type_name: None,
                        stack: vec![ConvertFrame::new(root_vm, FullSpan::ZERO)],
                        last_node: None,
                    },
                    awaiting_value: false,
                }));
            }
            Operation::Fold => {
                let node = self.this_receiver()?.as_object()?;
                let args = self.syntax_args(2)?;
                let initial = args[0].clone();
                let Value::Function(operator) = args[1] else {
                    return Err(invalid("Node.fold operator must be a function"));
                };
                self.frames.last_mut().expect("active frame").syntax_run = Some(Box::new(Run {
                    task: SyntaxTask::Fold {
                        pending: vec![node],
                        operator,
                        acc: initial,
                        current: None,
                        phase: 0,
                    },
                    awaiting_value: false,
                }));
            }
            Operation::FindChild
            | Operation::FindChildOrNull
            | Operation::FindChildren
            | Operation::FindChildOfType
            | Operation::FindChildOfTypeOrNull
            | Operation::FindChildrenOfType => {
                let node = self.this_receiver()?.as_object()?;
                let args = self.syntax_args(1)?;
                let matcher = match operation {
                    Operation::FindChild | Operation::FindChildOrNull | Operation::FindChildren => {
                        let Value::Function(pred) = args[0] else {
                            return Err(invalid("Node.findChild* predicate must be a function"));
                        };
                        Matcher::Predicate(pred)
                    }
                    _ => {
                        let Value::String(ty) = &args[0] else {
                            return Err(invalid("Node.findChild*OfType argument must be a String"));
                        };
                        Matcher::NodeType(ty.clone())
                    }
                };
                let mode = match operation {
                    Operation::FindChild | Operation::FindChildOfType => SearchMode::First {
                        throw_if_missing: true,
                    },
                    Operation::FindChildOrNull | Operation::FindChildOfTypeOrNull => {
                        SearchMode::First {
                            throw_if_missing: false,
                        }
                    }
                    Operation::FindChildren | Operation::FindChildrenOfType => SearchMode::All,
                    _ => unreachable!(),
                };
                let frame_index = self.frames.len() - 1;
                self.frames[frame_index].syntax_run = Some(Box::new(Run {
                    task: SyntaxTask::FindChild {
                        pending: Vec::new(),
                        matcher,
                        mode,
                        matches: Vec::new(),
                        current: Some(node),
                        phase: 0,
                    },
                    awaiting_value: true,
                }));
                self.force(node, node, "children".into(), false, true, false)?;
            }
            Operation::FindParent
            | Operation::FindParentOrNull
            | Operation::FindParentOfType
            | Operation::FindParentOfTypeOrNull
            | Operation::FindParents
            | Operation::HasParent
            | Operation::HasParentOfType => {
                let node = self.this_receiver()?.as_object()?;
                let args = self.syntax_args(1)?;
                let matcher = match operation {
                    Operation::FindParent
                    | Operation::FindParentOrNull
                    | Operation::FindParents
                    | Operation::HasParent => {
                        let Value::Function(pred) = args[0] else {
                            return Err(invalid("Node.*Parent* predicate must be a function"));
                        };
                        Matcher::Predicate(pred)
                    }
                    _ => {
                        let Value::String(ty) = &args[0] else {
                            return Err(invalid("Node.*ParentOfType argument must be a String"));
                        };
                        Matcher::NodeType(ty.clone())
                    }
                };
                let mode = match operation {
                    Operation::FindParent | Operation::FindParentOfType => SearchMode::First {
                        throw_if_missing: true,
                    },
                    Operation::FindParentOrNull | Operation::FindParentOfTypeOrNull => {
                        SearchMode::First {
                            throw_if_missing: false,
                        }
                    }
                    Operation::FindParents => SearchMode::All,
                    Operation::HasParent | Operation::HasParentOfType => SearchMode::Has,
                    _ => unreachable!(),
                };
                let frame_index = self.frames.len() - 1;
                self.frames[frame_index].syntax_run = Some(Box::new(Run {
                    task: SyntaxTask::FindParent {
                        matcher,
                        mode,
                        matches: Vec::new(),
                        current: None,
                        phase: 0,
                    },
                    awaiting_value: true,
                }));
                self.force(node, node, "parent".into(), false, true, false)?;
            }
            Operation::ReplaceChild
            | Operation::ReplaceChildren
            | Operation::ReplaceChildOfType
            | Operation::ReplaceChildrenOfType => {
                let root = self.this_receiver()?.as_object()?;
                let args = self.syntax_args(2)?;
                let first_only = matches!(
                    operation,
                    Operation::ReplaceChild | Operation::ReplaceChildOfType
                );
                let matcher = match operation {
                    Operation::ReplaceChild | Operation::ReplaceChildren => {
                        let Value::Function(pred) = args[0] else {
                            return Err(invalid("Node.replaceChild* predicate must be a function"));
                        };
                        Matcher::Predicate(pred)
                    }
                    _ => {
                        let Value::String(ty) = &args[0] else {
                            return Err(invalid(
                                "Node.replaceChild*OfType argument must be a String",
                            ));
                        };
                        Matcher::NodeType(ty.clone())
                    }
                };
                let Value::Function(replacer) = args[1] else {
                    return Err(invalid("Node.replaceChild* replacer must be a function"));
                };
                let frame_index = self.frames.len() - 1;
                self.frames[frame_index].syntax_run = Some(Box::new(Run {
                    task: SyntaxTask::Replace {
                        root,
                        matcher,
                        first_only,
                        replacer,
                        done: false,
                        search_frames: Vec::new(),
                        phase: Some(ReplacePhase::ReadChildren { node: root }),
                        rebuild_frames: Vec::new(),
                        rebuild_result: None,
                        in_rebuild: false,
                    },
                    awaiting_value: true,
                }));
                self.force(root, root, "children".into(), false, true, false)?;
            }
        }
        Ok(())
    }

    fn force_syntax_member(
        &mut self,
        frame_index: usize,
        mut run: Box<Run>,
        object: ObjectId,
        name: &'static str,
    ) -> Result<Option<Box<Run>>, RuntimeError> {
        run.awaiting_value = true;
        self.frames[frame_index].syntax_run = Some(run);
        self.force(object, object, name.into(), false, true, false)?;
        if self.frames.len() == frame_index + 1 {
            Ok(self.frames[frame_index].syntax_run.take())
        } else {
            Ok(None)
        }
    }

    fn invoke_syntax_fn(
        &mut self,
        frame_index: usize,
        mut run: Box<Run>,
        func: ObjectId,
        args: Vec<Value>,
    ) -> Result<Option<Box<Run>>, RuntimeError> {
        run.awaiting_value = true;
        self.frames[frame_index].syntax_run = Some(run);
        self.invoke_function(func, args, false)?;
        if self.frames.len() == frame_index + 1 {
            Ok(self.frames[frame_index].syntax_run.take())
        } else {
            Ok(None)
        }
    }

    fn check_bool_return(&self, value: Value) -> Result<bool, RuntimeError> {
        match value {
            Value::Bool(b) => Ok(b),
            other => Err(type_error(
                &TypeCheck::Boolean,
                &other,
                &self.program.module_name,
                &self.heap,
            )?),
        }
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn step_syntax(&mut self) -> Result<(), RuntimeError> {
        const MAX_SYNTAX_SYNC_STEPS: usize = 64;
        let frame_index = self.frames.len() - 1;
        let mut run = self.frames[frame_index]
            .syntax_run
            .take()
            .ok_or_else(|| invalid("missing syntax run"))?;
        let mut sync_steps = 0usize;

        loop {
            if sync_steps >= MAX_SYNTAX_SYNC_STEPS {
                self.frames[frame_index].syntax_run = Some(run);
                return Ok(());
            }
            sync_steps += 1;
            match &mut run.task {
                SyntaxTask::AwaitDisplayUri => {
                    // Value::String(uri) was pushed onto stack by complete_frame_transform.
                    return Ok(());
                }
                SyntaxTask::ParseResource {
                    resource,
                    is_expr,
                    or_null,
                    step,
                    text,
                } => {
                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let val = self.pop()?;
                        if *step == 1 {
                            let Value::String(s) = val else {
                                return Err(invalid("Resource.text must be String"));
                            };
                            *text = Some(s);
                        } else if *step == 2 {
                            let Value::String(uri) = val else {
                                return Err(invalid("Resource.uri must be String"));
                            };
                            let src = text.take().expect("Resource text read");
                            let res =
                                self.parse_source_into_node(&src, Some(uri), *is_expr, *or_null)?;
                            self.stack.push(res);
                            return Ok(());
                        }
                    }
                    let res_id = *resource;
                    if *step == 0 {
                        *step = 1;
                        let Some(next_run) =
                            self.force_syntax_member(frame_index, run, res_id, "text")?
                        else {
                            return Ok(());
                        };
                        run = next_run;
                        continue;
                    }
                    if *step == 1 {
                        *step = 2;
                        let Some(next_run) =
                            self.force_syntax_member(frame_index, run, res_id, "uri")?
                        else {
                            return Ok(());
                        };
                        run = next_run;
                        continue;
                    }
                    return Err(invalid("unexpected ParseResource step"));
                }
                SyntaxTask::RenderValue {
                    renderer,
                    root_vm,
                    grammar_version,
                    root_type_name,
                    stack,
                    last_node,
                } => {
                    if grammar_version.is_none() {
                        if run.awaiting_value {
                            run.awaiting_value = false;
                            let Value::String(ver) = self.pop()? else {
                                return Err(invalid("FormattingRenderer.grammarVersion string"));
                            };
                            let parsed = ver
                                .as_str()
                                .and_then(GrammarVersion::parse_name)
                                .ok_or_else(|| invalid("FormattingRenderer.grammarVersion"))?;
                            *grammar_version = Some(parsed);
                        } else {
                            let renderer_id = *renderer;
                            let Some(next_run) = self.force_syntax_member(
                                frame_index,
                                run,
                                renderer_id,
                                "grammarVersion",
                            )?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                    }

                    let is_root = stack.len() == 1;
                    let Some(top) = stack.last_mut() else {
                        let root_node = last_node.take().expect("converted root CST node");
                        let version = grammar_version.expect("grammar version");
                        match Formatter::new(version).format_node(&root_node) {
                            Ok(rendered) => {
                                self.stack.push(Value::string(rendered));
                                return Ok(());
                            }
                            Err(_) => {
                                let type_name = root_type_name
                                    .clone()
                                    .unwrap_or_else(|| root_node.kind.as_str().into());
                                return Err(cannot_render_syntax_node_error(&type_name));
                            }
                        }
                    };

                    if let Some(converted_child) = last_node.take() {
                        top.children.push(converted_child);
                    }

                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let val = self.pop()?;
                        match top.step {
                            1 => {
                                // `type`
                                let Value::String(ty_str) = val else {
                                    return Err(invalid("Node.type must be String"));
                                };
                                if is_root {
                                    *root_type_name = Some(ty_str.clone());
                                }
                                let Some(kind) = ty_str.as_str().and_then(NodeType::parse) else {
                                    let root_ty = root_type_name.clone().unwrap_or(ty_str);
                                    return Err(cannot_render_syntax_node_error(&root_ty));
                                };
                                top.node_type = Some(kind);
                                top.step = 2;
                            }
                            3 => {
                                // `span`
                                if val.is_null() {
                                    top.span = top.fallback_span;
                                    top.step = 10;
                                } else {
                                    top.span_obj = Some(val.as_object()?);
                                    top.step = 4;
                                }
                            }
                            4 => {
                                // `span.start`
                                top.start_obj = Some(val.as_object()?);
                                top.step = 5;
                            }
                            5 => {
                                // `span.end`
                                top.end_obj = Some(val.as_object()?);
                                top.step = 6;
                            }
                            6 => {
                                let Value::Int(v) = val else {
                                    return Err(invalid("SourceLocation.line Int"));
                                };
                                top.line_begin = v.get().max(0) as usize;
                                top.step = 7;
                            }
                            7 => {
                                let Value::Int(v) = val else {
                                    return Err(invalid("SourceLocation.column Int"));
                                };
                                top.col_begin = v.get().max(0) as usize;
                                top.step = 8;
                            }
                            8 => {
                                let Value::Int(v) = val else {
                                    return Err(invalid("SourceLocation.line Int"));
                                };
                                top.line_end = v.get().max(0) as usize;
                                top.step = 9;
                            }
                            9 => {
                                let Value::Int(v) = val else {
                                    return Err(invalid("SourceLocation.column Int"));
                                };
                                top.col_end = v.get().max(0) as usize;
                                let own_span = FullSpan {
                                    char_index: 0,
                                    length: 0,
                                    line_begin: top.line_begin,
                                    col_begin: top.col_begin,
                                    line_end: top.line_end,
                                    col_end: top.col_end,
                                };
                                top.span = if own_span == FullSpan::ZERO {
                                    top.fallback_span
                                } else {
                                    own_span
                                };
                                top.step = 10;
                            }
                            11 => {
                                // `children`
                                let list_id = val.as_object()?;
                                top.child_vms = list_object_elements(&self.heap, list_id)?;
                                top.children.reserve(top.child_vms.len());
                                top.step = 12;
                            }
                            13 => {
                                // `text`
                                let kind = top.node_type.expect("node type");
                                let span = top.span;
                                let children = std::mem::take(&mut top.children);
                                let mut node = if children.is_empty() {
                                    CstNode::leaf(kind, span)
                                } else {
                                    CstNode::with_span(kind, span, children)
                                };
                                if let Value::String(text) = val {
                                    node.set_text(text.to_java_utf8());
                                }
                                stack.pop();
                                *last_node = Some(node);
                                continue;
                            }
                            _ => return Err(invalid("unexpected RenderValue step")),
                        }
                    }

                    let is_root = stack.len() == 1;
                    let Some(top) = stack.last_mut() else {
                        continue;
                    };
                    match top.step {
                        0 => {
                            // Fast path: verbatim parsed node still carrying its own storage.
                            let node_id = top.node_vm;
                            if let Some(SyntaxObjectData::ParsedNode(nd)) =
                                self.heap.get(node_id)?.syntax_data()
                            {
                                let materialized = nd.cst_node().clone_materialized(&nd.source);
                                if is_root {
                                    *root_type_name = Some(materialized.kind.as_str().into());
                                }
                                stack.pop();
                                *last_node = Some(materialized);
                                continue;
                            }
                            top.step = 1;
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, node_id, "type")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                        2 => {
                            let node_id = top.node_vm;
                            top.step = 3;
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, node_id, "span")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                        4 => {
                            let span_id = top.span_obj.expect("span object");
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, span_id, "start")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                        5 => {
                            let span_id = top.span_obj.expect("span object");
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, span_id, "end")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                        6 => {
                            let start_id = top.start_obj.expect("start location");
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, start_id, "line")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                        7 => {
                            let start_id = top.start_obj.expect("start location");
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, start_id, "column")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                        8 => {
                            let end_id = top.end_obj.expect("end location");
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, end_id, "line")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                        9 => {
                            let end_id = top.end_obj.expect("end location");
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, end_id, "column")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                        10 => {
                            let node_id = top.node_vm;
                            top.step = 11;
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, node_id, "children")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                        12 => {
                            if top.child_index < top.child_vms.len() {
                                let child_vm = top.child_vms[top.child_index];
                                let parent_span = top.span;
                                top.child_index += 1;
                                stack.push(ConvertFrame::new(child_vm, parent_span));
                                continue;
                            }
                            let node_id = top.node_vm;
                            top.step = 13;
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, node_id, "text")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                        _ => {
                            let _ = root_vm;
                            return Err(invalid("unexpected RenderValue state"));
                        }
                    }
                }
                SyntaxTask::Fold {
                    pending,
                    operator,
                    acc,
                    current,
                    phase,
                } => {
                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let val = self.pop()?;
                        if *phase == 1 {
                            *acc = val;
                            let node = current.expect("fold current node");
                            *phase = 2;
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, node, "children")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        } else if *phase == 2 {
                            let list_id = val.as_object()?;
                            let children = list_object_elements(&self.heap, list_id)?;
                            for child in children.into_iter().rev() {
                                pending.push(child);
                            }
                            *current = None;
                            *phase = 0;
                        }
                    }
                    let Some(node) = pending.pop() else {
                        let result = std::mem::replace(acc, Value::Null);
                        self.stack.push(result);
                        return Ok(());
                    };
                    *current = Some(node);
                    *phase = 1;
                    let op = *operator;
                    let cur_acc = acc.clone();
                    let Some(next_run) = self.invoke_syntax_fn(
                        frame_index,
                        run,
                        op,
                        vec![cur_acc, Value::Object(node)],
                    )?
                    else {
                        return Ok(());
                    };
                    run = next_run;
                    continue;
                }
                SyntaxTask::FindChild {
                    pending,
                    matcher,
                    mode,
                    matches,
                    current,
                    phase,
                } => {
                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let val = self.pop()?;
                        match *phase {
                            0 | 3 => {
                                let list_id = val.as_object()?;
                                let children = list_object_elements(&self.heap, list_id)?;
                                for child in children.into_iter().rev() {
                                    pending.push(child);
                                }
                                *current = None;
                                *phase = 1;
                            }
                            2 => {
                                let node = current.expect("current node");
                                let matched = match matcher {
                                    Matcher::Predicate(_) => self.check_bool_return(val)?,
                                    Matcher::NodeType(expected) => match val {
                                        Value::String(actual) => actual == *expected,
                                        _ => false,
                                    },
                                };
                                if matched {
                                    match *mode {
                                        SearchMode::First { .. } => {
                                            self.stack.push(Value::Object(node));
                                            return Ok(());
                                        }
                                        SearchMode::All => {
                                            matches.push(Value::Object(node));
                                        }
                                        SearchMode::Has => {
                                            self.stack.push(Value::Bool(true));
                                            return Ok(());
                                        }
                                    }
                                }
                                *phase = 3;
                                let Some(next_run) =
                                    self.force_syntax_member(frame_index, run, node, "children")?
                                else {
                                    return Ok(());
                                };
                                run = next_run;
                                continue;
                            }
                            _ => return Err(invalid("unexpected FindChild phase")),
                        }
                    }

                    let Some(node) = pending.pop() else {
                        match *mode {
                            SearchMode::All => {
                                let items = std::mem::take(matches);
                                let length = items.len();
                                if length == 0 {
                                    let empty = self.empty_strict_collection(CollectionKind::List);
                                    self.stack.push(Value::Object(empty));
                                } else {
                                    self.stack.extend(items);
                                    self.collection_instruction(Instruction::MakeList { length })?;
                                }
                                return Ok(());
                            }
                            SearchMode::First {
                                throw_if_missing: false,
                            } => {
                                self.stack.push(Value::Null);
                                return Ok(());
                            }
                            SearchMode::First {
                                throw_if_missing: true,
                            } => {
                                let msg = match matcher {
                                    Matcher::Predicate(_) => PklString::from(
                                        "Cannot find a child node matching the predicate.",
                                    ),
                                    Matcher::NodeType(ty) => {
                                        PklString::from("Cannot find a child node of type `")
                                            .concat(ty)
                                            .concat(&"`.".into())
                                    }
                                };
                                return Err(RuntimeError::new(ErrorKind::Type, msg));
                            }
                            SearchMode::Has => {
                                self.stack.push(Value::Bool(false));
                                return Ok(());
                            }
                        }
                    };
                    *current = Some(node);
                    *phase = 2;
                    match matcher.clone() {
                        Matcher::Predicate(pred) => {
                            let Some(next_run) = self.invoke_syntax_fn(
                                frame_index,
                                run,
                                pred,
                                vec![Value::Object(node)],
                            )?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                        Matcher::NodeType(_) => {
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, node, "type")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                    }
                }
                SyntaxTask::FindParent {
                    matcher,
                    mode,
                    matches,
                    current,
                    phase,
                } => {
                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let val = self.pop()?;
                        if *phase == 0 {
                            if val.is_null() {
                                match *mode {
                                    SearchMode::Has => {
                                        self.stack.push(Value::Bool(false));
                                        return Ok(());
                                    }
                                    SearchMode::All => {
                                        let items = std::mem::take(matches);
                                        let length = items.len();
                                        if length == 0 {
                                            let empty =
                                                self.empty_strict_collection(CollectionKind::List);
                                            self.stack.push(Value::Object(empty));
                                        } else {
                                            self.stack.extend(items);
                                            self.collection_instruction(Instruction::MakeList {
                                                length,
                                            })?;
                                        }
                                        return Ok(());
                                    }
                                    SearchMode::First {
                                        throw_if_missing: false,
                                    } => {
                                        self.stack.push(Value::Null);
                                        return Ok(());
                                    }
                                    SearchMode::First {
                                        throw_if_missing: true,
                                    } => {
                                        let msg = match matcher {
                                            Matcher::Predicate(_) => PklString::from(
                                                "Cannot find a parent node matching the predicate.",
                                            ),
                                            Matcher::NodeType(ty) => PklString::from(
                                                "Cannot find a parent node of type `",
                                            )
                                            .concat(ty)
                                            .concat(&"`.".into()),
                                        };
                                        return Err(RuntimeError::new(ErrorKind::Type, msg));
                                    }
                                }
                            }
                            let parent_id = val.as_object()?;
                            *current = Some(parent_id);
                            *phase = 1;
                            match matcher.clone() {
                                Matcher::Predicate(pred) => {
                                    let Some(next_run) = self.invoke_syntax_fn(
                                        frame_index,
                                        run,
                                        pred,
                                        vec![Value::Object(parent_id)],
                                    )?
                                    else {
                                        return Ok(());
                                    };
                                    run = next_run;
                                    continue;
                                }
                                Matcher::NodeType(_) => {
                                    let Some(next_run) = self.force_syntax_member(
                                        frame_index,
                                        run,
                                        parent_id,
                                        "type",
                                    )?
                                    else {
                                        return Ok(());
                                    };
                                    run = next_run;
                                    continue;
                                }
                            }
                        } else if *phase == 1 {
                            let node = current.expect("current parent node");
                            let matched = match matcher {
                                Matcher::Predicate(_) => self.check_bool_return(val)?,
                                Matcher::NodeType(expected) => match val {
                                    Value::String(actual) => actual == *expected,
                                    _ => false,
                                },
                            };
                            if matched {
                                match *mode {
                                    SearchMode::Has => {
                                        self.stack.push(Value::Bool(true));
                                        return Ok(());
                                    }
                                    SearchMode::First { .. } => {
                                        self.stack.push(Value::Object(node));
                                        return Ok(());
                                    }
                                    SearchMode::All => {
                                        matches.push(Value::Object(node));
                                    }
                                }
                            }
                            *phase = 0;
                            let Some(next_run) =
                                self.force_syntax_member(frame_index, run, node, "parent")?
                            else {
                                return Ok(());
                            };
                            run = next_run;
                            continue;
                        }
                    }
                    return Err(invalid("unexpected FindParent state"));
                }
                SyntaxTask::Replace {
                    root,
                    matcher,
                    first_only,
                    replacer,
                    done,
                    search_frames,
                    phase,
                    rebuild_frames,
                    rebuild_result,
                    in_rebuild,
                } => {
                    if !*in_rebuild {
                        // Phase 1: DFS replacement search (`ReplaceSearch.replaceBelow`)
                        if run.awaiting_value {
                            run.awaiting_value = false;
                            let val = self.pop()?;
                            match phase.take() {
                                Some(ReplacePhase::ReadChildren { node }) => {
                                    let list_id = val.as_object()?;
                                    let children = list_object_elements(&self.heap, list_id)?;
                                    search_frames.push(ReplaceFrame {
                                        basis: node,
                                        children,
                                        index: 0,
                                        modified: None,
                                    });
                                }
                                Some(ReplacePhase::MatchChild { child }) => {
                                    let matched = match matcher {
                                        Matcher::Predicate(_) => self.check_bool_return(val)?,
                                        Matcher::NodeType(expected) => match val {
                                            Value::String(actual) => actual == *expected,
                                            _ => false,
                                        },
                                    };
                                    if matched {
                                        *phase = Some(ReplacePhase::ApplyReplacer { child });
                                        let rep = *replacer;
                                        let Some(next_run) = self.invoke_syntax_fn(
                                            frame_index,
                                            run,
                                            rep,
                                            vec![Value::Object(child)],
                                        )?
                                        else {
                                            return Ok(());
                                        };
                                        run = next_run;
                                        continue;
                                    } else {
                                        *phase = Some(ReplacePhase::ReadChildren { node: child });
                                        let Some(next_run) = self.force_syntax_member(
                                            frame_index,
                                            run,
                                            child,
                                            "children",
                                        )?
                                        else {
                                            return Ok(());
                                        };
                                        run = next_run;
                                        continue;
                                    }
                                }
                                Some(ReplacePhase::ApplyReplacer { .. }) => {
                                    let node_class = self.syntax_class("Node")?;
                                    let node_def = self.heap.class_definition(node_class)?.clone();
                                    if !classes::accepts_nominal(node_def.id, &val, &self.heap) {
                                        return Err(type_error(
                                            &TypeCheck::Class {
                                                module: node_def.module,
                                                id: node_def.id,
                                                name: node_def.name,
                                            },
                                            &val,
                                            &self.program.module_name,
                                            &self.heap,
                                        )?);
                                    }
                                    let replacement_id = val.as_object()?;
                                    if *first_only {
                                        *done = true;
                                    }
                                    let top = search_frames.last_mut().expect("search frame");
                                    let child_idx = top.index - 1;
                                    let items = top.modified.get_or_insert_with(|| {
                                        top.children
                                            .iter()
                                            .copied()
                                            .map(ReplaceItem::Keep)
                                            .collect()
                                    });
                                    items[child_idx] = ReplaceItem::Keep(replacement_id);
                                }
                                None => return Err(invalid("unexpected Replace search phase")),
                            }
                        }

                        // Advance search stack
                        loop {
                            let Some(top) = search_frames.last_mut() else {
                                return Err(invalid("empty Replace search stack"));
                            };
                            if !*done && top.index < top.children.len() {
                                let child = top.children[top.index];
                                top.index += 1;
                                *phase = Some(ReplacePhase::MatchChild { child });
                                match matcher.clone() {
                                    Matcher::Predicate(pred) => {
                                        let Some(next_run) = self.invoke_syntax_fn(
                                            frame_index,
                                            run,
                                            pred,
                                            vec![Value::Object(child)],
                                        )?
                                        else {
                                            return Ok(());
                                        };
                                        run = next_run;
                                        break;
                                    }
                                    Matcher::NodeType(_) => {
                                        let Some(next_run) = self.force_syntax_member(
                                            frame_index,
                                            run,
                                            child,
                                            "type",
                                        )?
                                        else {
                                            return Ok(());
                                        };
                                        run = next_run;
                                        break;
                                    }
                                }
                            } else {
                                let finished = search_frames.pop().expect("search frame");
                                if let Some(parent) = search_frames.last_mut() {
                                    if let Some(child_items) = finished.modified {
                                        let child_idx = parent.index - 1;
                                        let items = parent.modified.get_or_insert_with(|| {
                                            parent
                                                .children
                                                .iter()
                                                .copied()
                                                .map(ReplaceItem::Keep)
                                                .collect()
                                        });
                                        items[child_idx] = ReplaceItem::Rebuilt {
                                            basis: finished.basis,
                                            children: child_items,
                                        };
                                    }
                                } else {
                                    // Root search finished — transition to Phase 2 (Rebuild / Reparent)
                                    *in_rebuild = true;
                                    if let Some(root_items) = finished.modified {
                                        let result_obj = self.allocate_built_node(*root, None)?;
                                        rebuild_frames.push(RebuildFrame::Build {
                                            result: result_obj,
                                            items: root_items,
                                            index: 0,
                                            built_children: Vec::new(),
                                        });
                                    } else {
                                        rebuild_frames.push(RebuildFrame::Reparent {
                                            node: *root,
                                            parent: None,
                                            reading_children: false,
                                        });
                                    }
                                    break;
                                }
                            }
                        }
                        continue;
                    }

                    // Phase 2: Cooperative rebuild / reparent (`SyntaxNodes.rebuild` / `build` / `reparent`)
                    if run.awaiting_value {
                        run.awaiting_value = false;
                        let val = self.pop()?;
                        let Some(RebuildFrame::Reparent {
                            node,
                            parent,
                            reading_children: true,
                        }) = rebuild_frames.pop()
                        else {
                            return Err(invalid("unexpected Replace rebuild awaiting state"));
                        };
                        let list_id = val.as_object()?;
                        let children = list_object_elements(&self.heap, list_id)?;
                        let result_obj = self.allocate_built_node(node, parent)?;
                        let items = children.into_iter().map(ReplaceItem::Keep).collect();
                        rebuild_frames.push(RebuildFrame::Build {
                            result: result_obj,
                            items,
                            index: 0,
                            built_children: Vec::new(),
                        });
                    }

                    loop {
                        if let Some(child_id) = rebuild_result.take() {
                            if let Some(RebuildFrame::Build { built_children, .. }) =
                                rebuild_frames.last_mut()
                            {
                                built_children.push(Value::Object(child_id));
                            } else {
                                self.stack.push(Value::Object(child_id));
                                return Ok(());
                            }
                        }
                        let Some(top) = rebuild_frames.last_mut() else {
                            return Err(invalid("missing Replace rebuild result"));
                        };
                        match top {
                            RebuildFrame::Reparent {
                                node,
                                parent,
                                reading_children,
                            } => {
                                let node_id = *node;
                                let parent_id = *parent;
                                if let Some(SyntaxObjectData::ParsedNode(nd)) =
                                    self.heap.get(node_id)?.syntax_data()
                                {
                                    let copied = nd.with_parent(parent_id);
                                    let new_id = self.allocate_parsed_node(copied)?;
                                    rebuild_frames.pop();
                                    *rebuild_result = Some(new_id);
                                    continue;
                                }
                                *reading_children = true;
                                let Some(next_run) = self.force_syntax_member(
                                    frame_index,
                                    run,
                                    node_id,
                                    "children",
                                )?
                                else {
                                    return Ok(());
                                };
                                run = next_run;
                                break;
                            }
                            RebuildFrame::Build {
                                result,
                                items,
                                index,
                                built_children,
                            } => {
                                if *index < items.len() {
                                    let parent_obj = *result;
                                    let item = std::mem::replace(
                                        &mut items[*index],
                                        ReplaceItem::Keep(parent_obj),
                                    );
                                    *index += 1;
                                    match item {
                                        ReplaceItem::Keep(child) => {
                                            rebuild_frames.push(RebuildFrame::Reparent {
                                                node: child,
                                                parent: Some(parent_obj),
                                                reading_children: false,
                                            });
                                        }
                                        ReplaceItem::Rebuilt { basis, children } => {
                                            let child_res =
                                                self.allocate_built_node(basis, Some(parent_obj))?;
                                            rebuild_frames.push(RebuildFrame::Build {
                                                result: child_res,
                                                items: children,
                                                index: 0,
                                                built_children: Vec::new(),
                                            });
                                        }
                                    }
                                    continue;
                                }
                                let result_id = *result;
                                let children_vals = std::mem::take(built_children);
                                let length = children_vals.len();
                                let list_val = if length == 0 {
                                    Value::Object(
                                        self.empty_strict_collection(CollectionKind::List),
                                    )
                                } else {
                                    self.stack.extend(children_vals);
                                    self.collection_instruction(Instruction::MakeList { length })?;
                                    self.pop()?
                                };
                                self.heap.get_mut(result_id)?.member_values.insert(
                                    CacheKey {
                                        owner: None,
                                        name: "children".into(),
                                        method: false,
                                        entry: false,
                                    },
                                    list_val,
                                );
                                rebuild_frames.pop();
                                *rebuild_result = Some(result_id);
                                continue;
                            }
                        }
                    }
                    continue;
                }
            }
        }
    }
}
