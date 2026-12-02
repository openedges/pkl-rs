//! Bounded, resumable bytecode candidate. This is an architecture experiment, not full Pkl.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::heap::{
    CacheEntry, CacheKey, Class, CollectionKind, Environment, ExecutableOwnerId, ExecutionSite,
    Function, Heap, HeapStats, LazyState, Member, Object, Scope, TypeNodeId,
};
use crate::logging::{EvaluationContext, FrameTransformRequest, LogRequest, LoggerFailure};
use crate::source::Span;
use crate::value::{ErrorKind, ObjectId, PklString, RuntimeError, RuntimeFrame, Value};
pub(crate) mod amendment;
mod analyze;
pub(crate) mod annotations;
mod any;
mod base_snapshot;
pub(crate) mod builtins;
mod bytes;
pub(crate) mod classes;
mod code_storage;
mod collection_addition;
pub(crate) mod collection_conversions;
mod collection_transforms;
pub mod collections;
pub mod columnar_value;
mod data_size;
pub(crate) mod deprecation;
mod duration;
mod fast_int;
mod int_seq;
mod lazy_collections;
mod list_ops;
mod map_ops;
mod mapping_ops;
pub(crate) mod reflection;
mod regex;
pub(crate) mod repl;
pub(crate) mod schema;
mod set_order;
mod set_sequence;
mod string_transforms;
pub use code_storage::CodeStorage;
mod compiler_expressions;
mod converters;
pub(crate) mod equality;
mod forcing;
mod generics;
pub(crate) mod glob;
mod glob_pattern;
mod glob_traversal;
mod guest_exceptions;
pub(crate) mod json_parser;
mod jsonnet;
pub(crate) mod modules;
pub(crate) mod net;
mod null;
mod platform;
mod query_lifecycle;
mod release;
mod session_expressions;
mod settings_paths;
mod stdlib_modules;
mod xml;
mod yaml_parser;
pub use session_expressions::{SessionExpressionError, compile_session_expression};
mod frame_transformation;
pub(crate) mod identity;
mod object_lookups;
mod output;
mod pair;
mod pcf_format;
mod pkl_binary_wire;
mod plist;
mod primitives;
#[cfg(test)]
mod receiver_tests;
pub(crate) mod reference;
mod rendering;
mod resources;
mod strings;
pub(crate) mod syntax_stdlib;
mod tracing;
#[cfg(test)]
mod type_equivalence_tests;
mod type_resolution;
mod typecheck;
mod uri_resolution;
mod yaml;
use typecheck::{TypeDestination, TypeRun};

#[derive(Clone, Debug)]
pub enum Instruction {
    LoadRefModule,
    LoadJsonnetModule,
    LoadXmlModule,
    LoadProtobufModule,
    LoadPklBinaryModule,
    ReflectCall(reflection::Operation),
    NetCall(net::Operation),
    SyntaxCall(syntax_stdlib::Operation),
    SyntaxProperty(syntax_stdlib::SyntaxProp),
    /// Execute the authored pkl:json Parser.parse external body.
    JsonParse,
    /// Pure lexical path resolution for authored EvaluatorSettings.resolveForOs.
    ResolveEvaluatorSettingsPath,
    /// Parse `.netrc` text into `Mapping<String, Mapping<String, Listing<String>>>`.
    NetRcHeaders,
    /// Construct a `pkl.ref#Reference` from `(domain, data)` and generic type arg `Type`.
    MakeReference,
    PlatformCurrent,
    ReleaseCurrent,
    BenchmarkRun,
    AnalyzeImportGraph,
    YamlParse {
        all: bool,
    },
    MirrorProperty(PklString),
    LoadBaseModule,
    /// Invoke a checked Function0 under a guest exception handler.
    GuestCatch {
        or_null: bool,
    },
    ImportModule(Box<modules::ImportSpec>),
    LoadPrimary(Arc<crate::modules::ModuleSourceSpec>),
    EvaluateQuery(Box<crate::source::SourceText>),
    EvaluateRawQuery(Box<crate::source::SourceText>),
    PrepareModuleImports(crate::modules::UnitId),
    CheckModuleOutput,
    /// Eager initialization in the private standard-library profile.
    BootstrapStdlib,
    MatchModuleVersion,
    ReadModuleVersion,
    CheckModuleVersion,
    EncodeUtf8,
    EncodePklBinary,
    OutputRenderer,
    RenderPcf {
        document: bool,
    },
    RenderPklBinary {
        document: bool,
    },
    RenderProtobuf {
        document: bool,
    },
    ProtobufRenderType,
    RenderXml {
        document: bool,
    },
    RenderJsonnet {
        document: bool,
    },
    RenderJson {
        document: bool,
    },
    RenderProperties {
        document: bool,
    },
    RenderPlist {
        document: bool,
    },
    RenderYaml {
        document: bool,
    },
    CheckAnnotationClass,
    PublishModuleMember {
        code: usize,
    },
    FinishModule,
    InitializeModuleParent,
    AppendAnnotation,
    BeginMemberAnnotations,
    InitializeDeprecation,
    StoreDeprecation,
    /// ObjectMethodNode initializes types via a raw call with (owner, owner).
    BeginObjectMethodSignature,
    EndObjectMethodSignature,
    PrepareMethodCall {
        lookup: usize,
        arity: usize,
        after_arguments: bool,
    },
    PublishMemberAnnotations {
        code: usize,
    },
    PublishAnnotatedClassMember {
        template: usize,
        index: usize,
    },
    BuiltinTypeAlias(PklString),
    BeginTypeAlias {
        declaration: usize,
        name: Box<PklString>,
        end: usize,
    },
    FinishTypeAlias,
    CheckTypeAliasInitialized,
    ValidateTypeArguments {
        ty: Box<TypeCheck>,
        aliases: Vec<RuntimeFrame>,
    },
    BuiltinClass(Box<TypeCheck>),
    ReferenceRenderMethod,
    Constant(Value),
    WrapNullableDefault {
        defined: bool,
    },
    StripNullDefault,
    AmendEmpty,
    Input(usize),
    LoadLocal(usize),
    StoreLocal(usize),
    /// Check first, then store using the declaration's frame-slot representation.
    BindLocal {
        depth: Option<usize>,
        ty: Box<TypeCheck>,
    },
    PushLocal,
    PopLocal,
    EnterForScope {
        bindings: usize,
    },
    LeaveForScope,
    Swap,
    /// Place a late-resolved lexical method beneath its already evaluated arguments.
    RotateStackRight(usize),
    BeginCollection {
        kind: crate::heap::CollectionKind,
        has_parent: bool,
        specialized: bool,
    },
    EndCollection,
    SetCollectionDefault {
        defined: bool,
        origin: Option<Box<RuntimeFrame>>,
    },
    /// Instantiate a collection element default after lexical type substitution.
    SetCollectionTypeDefault {
        ty: Box<TypeCheck>,
        origin: Option<Box<RuntimeFrame>>,
    },
    /// Resolve a generic constructor's parent using this invocation's actual type.
    GenericConstructorParent {
        ty: Box<TypeCheck>,
        source: Box<TypeArgumentSource>,
        cache: bool,
    },
    AddCollectionProperty(Box<Member>),
    AddCollectionElement(Box<Member>),
    AddCollectionEntry {
        member: Box<Member>,
        check_index: bool,
        span: Span,
    },
    CheckMapSpread,
    OpenIterator {
        nullable: bool,
        spread: bool,
    },
    IteratorNext {
        end: usize,
    },
    SpreadMember,
    OpenPredicate,
    PredicateNext {
        end: usize,
    },
    AddPredicateMember(Box<Member>),
    Subscript {
        key_span: Span,
    },
    SuperSubscript {
        end: usize,
    },
    EntryParent {
        end: usize,
    },
    EntryDefault,
    EntryKey,
    ApplyEntryDefault,
    EmptyDynamic,
    InferPropertyParent,
    MakeList {
        length: usize,
    },
    /// Hash and insert one strict Map pair before evaluating the next pair.
    PrepareMapEntry,
    AddMapEntry,
    /// Hash and deduplicate one strict Set element before the next argument.
    PrepareSetElement,
    AddSetElement,
    /// Paguro keySet builds its hash table with put, without a contains probe.
    PutSetKey,
    LoadThis,
    LoadCustomThis,
    LoadOuter,
    LoadModule,
    NonNull,
    Throw,
    Trace {
        operand_span: Span,
    },
    ToString,
    /// Validates/stringifies an interpolated expression left-to-right, deferring
    /// pure `String`/`Int` formatting to `FinishInterpolation` for zero-temp concat.
    CheckInterpolate,
    /// Concatenates the top `count` checked interpolation parts into one `PklString`.
    FinishInterpolation(usize),
    /// Internal Java Object.toString conversion used by collection/foreign values.
    JavaValueString,
    StringRepeat,
    CollectionJoin,
    BeginConversion(collection_conversions::Operation),
    ObjectLookup(object_lookups::Lookup),
    ModuleRelativePathTo,
    ObjectDefault,
    ObjectDefaultProperty,
    ConversionNext {
        end: usize,
    },
    ConversionValue,
    ConversionPair,
    AppendConvertedMember,
    EndConversion,
    ConvertObject(collection_conversions::Operation),
    ReadConversionProperty,
    BeginLazyCollection(lazy_collections::Operation),
    LazyCollectionNext {
        end: usize,
    },
    LazyCollectionAccept {
        next: usize,
        end: usize,
    },
    EndLazyCollection,
    BeginCollectionEvery,
    CollectionEveryAccept {
        next: usize,
    },
    EndCollectionEvery,
    BeginCollectionTransform(collection_transforms::Transform),
    BeginCollectionProjection(collection_transforms::Projection),
    CollectionKeyOrder,
    CollectionTransformNext {
        end: usize,
    },
    CollectionTransformProject {
        next: usize,
    },
    CollectionFlatMapNext {
        end: usize,
    },
    AppendStrictElement,
    EndCollectionTransform,
    CollectionDistinctStep {
        next: usize,
        end: usize,
    },
    CollectionContainsStep {
        matched: usize,
    },
    StringEncode,
    Primitive(primitives::Operation),
    MakePair,
    PairConstructor,
    IntSeqConstructor,
    RegexConstructor,
    MakeRegex,
    RegexMatchProperty(regex::Property),
    MakeIntSeq,
    CheckIntSeqStep,
    BeginIntSeq(int_seq::Operation),
    IntSeqNext {
        end: usize,
    },
    IntSeqAccept,
    EndIntSeq,
    NullConstructor,
    CheckNullDefault,
    CheckObjectParameters {
        target: amendment::ParameterTarget,
    },
    PrepareFunctionAmendment {
        body: usize,
        arity: usize,
    },
    BeginFunctionAmendment {
        end: usize,
        function: Option<(usize, usize)>,
    },
    EndFunctionAmendment,
    InvokeAmendedParent,
    ContinueFunctionAmendment,
    CheckMixinArgument,
    Observe(Span),
    ObserveNativeLiteral {
        span: Span,
        rendered: Box<PklString>,
    },
    TestType(Box<TypeCheck>),
    JumpIfNull(usize),
    GetMember(PklString),
    GetMethod(PklString),
    GetImplicitProperty(PklString),
    GetImplicitMethod(PklString),
    GetImplicitCustomProperty(PklString),
    GetImplicitCustomMethod(PklString),
    GetConstMember(PklString),
    GetConstMethod(PklString),
    RequireConstProperty {
        name: PklString,
        owner_depth: usize,
        local: bool,
        method: bool,
    },
    ResolveType(Box<TypeCheck>),
    /// Resolve the actual declaration and class arity before argument nodes.
    /// Canonical `Class<T>` skips that argument region without resolving `T`.
    PrepareTypeArguments {
        recipe: usize,
        end: usize,
    },
    ResolvedClass(Box<TypeCheck>),
    /// A superclass use retains its authored label through deferred alias lookup.
    /// Annotation and default-instance class resolution use ResolvedClass instead.
    ResolvedSupertype {
        ty: Box<TypeCheck>,
        label: PklString,
    },
    ResolvedDefault {
        ty: Box<TypeCheck>,
        origin: Option<Box<RuntimeFrame>>,
    },
    ResolvedInferredParent {
        ty: Box<TypeCheck>,
        origin: Option<Box<RuntimeFrame>>,
        cache: bool,
        /// `AbstractInferParentFromMethodNode.isFinalType`: `ObjectMethodNode`
        /// always caches its first inferred parent even for non-final `module`
        /// / `this` return types.
        object_method: bool,
    },
    ResolveClassType {
        name: PklString,
        local: bool,
    },
    GetProperty {
        name: PklString,
        owner_depth: usize,
        local: bool,
    },
    GetAmbiguousProperty {
        name: PklString,
        owner_depth: usize,
        needs_const: bool,
    },
    GetMethodProperty {
        name: PklString,
        owner_depth: usize,
        local: bool,
    },
    GetSuperMember(PklString),
    GetSuperMethod(PklString),
    GetConstSuperMember(PklString),
    GetConstSuperMethod(PklString),
    MakeFunction {
        block: usize,
        arity: usize,
        method: bool,
        capture_custom_this: bool,
    },
    PipeApply,
    Call {
        arity: usize,
        method: bool,
    },
    PushActiveMethodCall {
        method_on_stack: bool,
        type_args: Option<Box<[CallTypeArg]>>,
    },
    PopActiveMethodCall,
    CallWithActive {
        arity: usize,
        method: bool,
    },
    InferMethodArgumentParent(usize),
    CheckType(Box<TypeCheck>),
    CheckTypeIfGenericArgs(Box<TypeCheck>),
    EmitModuleWarning(Box<crate::resolver::ModuleTypeWarning>),
    Duplicate,
    Pop,
    Negate,
    Not,
    CheckBoolean,
    CheckLogicalLeft {
        or: bool,
    },
    CheckLogicalRight {
        or: bool,
    },
    JumpIfNotNull(usize),
    /// Publish the evaluator-owned singleton before any initialization can fail.
    BeginClass {
        template: usize,
        class: Box<Class>,
        header_span: Span,
        end: usize,
    },
    SetClassParent,
    SetDefaultClassParent,
    PublishClassMember {
        template: usize,
        index: usize,
    },
    FinishClass,
    MakeInstance {
        template: usize,
    },
    MakeBuiltinInstance {
        template: usize,
    },
    DefaultClassInstance,
    CheckByte,
    MakeBytes {
        length: usize,
    },
    Undefined(PklString),
    AbstractMember {
        name: PklString,
        method: bool,
    },
    Unsupported(PklString),
    Fail(Box<RuntimeError>),
    MakeObject {
        template: usize,
        has_parent: bool,
    },
    Add,
    /// Fused literal-right addition; preserves checked integer overflow and numeric types.
    AddIntConstant(i64),
    Subtract,
    Multiply,
    Divide,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
    IntegerDivide,
    Remainder,
    Power,
    Jump(usize),
    JumpIfFalse(usize),
    ReadResource,
    /// Operand validation precedes glob URI preparation and Host expansion.
    ReadResourceGlob(Box<glob::Spec>),
    ImportGlob(Box<glob::Spec>),
    GlobMember,
    ResourceProperty(resources::Property),
    ReadResourceOrNull,
    Return,
}

/// Small stack-backed `ObjectId` set for cycle detection on short parent chains,
/// falling back to `BTreeSet` only beyond 8 ancestors.
pub(super) struct SmallObjectIdSet {
    inline: [ObjectId; 8],
    len: usize,
    overflow: Option<BTreeSet<ObjectId>>,
}

impl SmallObjectIdSet {
    #[inline(always)]
    pub(super) fn new() -> Self {
        Self {
            inline: [ObjectId {
                heap: 0,
                index: 0,
                generation: 0,
            }; 8],
            len: 0,
            overflow: None,
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn insert(&mut self, id: ObjectId) -> bool {
        if let Some(set) = &mut self.overflow {
            return set.insert(id);
        }
        if self.inline[..self.len].contains(&id) {
            return false;
        }
        if self.len < self.inline.len() {
            self.inline[self.len] = id;
            self.len += 1;
            return true;
        }
        let mut set: BTreeSet<ObjectId> = self.inline.into_iter().collect();
        let inserted = set.insert(id);
        self.overflow = Some(set);
        inserted
    }
}

/// A compiled type argument expression at a generic method call site.
#[derive(Clone, Debug)]
pub struct CallTypeArg {
    pub ty: TypeCheck,
    pub span: Span,
    pub owner_member: PklString,
    pub source: Option<Arc<crate::value::RuntimeSource>>,
}

/// A runtime-resolved method type argument captured in `Environment.method_type_arguments`.
#[derive(Clone, Debug)]
pub struct RuntimeTypeArgument {
    pub ty: TypeCheck,
    pub span: Span,
    pub owner_member: PklString,
    pub source: Option<Arc<crate::value::RuntimeSource>>,
    pub environment: Option<Box<Environment>>,
}

struct ActiveMethodCall {
    method: Option<ObjectId>,
    type_args: Option<Vec<RuntimeTypeArgument>>,
}

pub(crate) fn expected_type_arguments_msg(expected: usize, actual: usize) -> String {
    if expected == 1 {
        format!("Expected 1 type argument but got {actual}.")
    } else {
        format!("Expected {expected} type arguments but got {actual}.")
    }
}

pub(crate) fn expected_function_arguments_msg(expected: usize, actual: usize) -> String {
    if expected == 1 {
        format!("Expected 1 function argument but got {actual}.")
    } else {
        format!("Expected {expected} function arguments but got {actual}.")
    }
}

/// Type checks supported by the shared evaluator. Parametric collections use
/// resumable checks and lazy wrappers; function types preserve metadata and check arity.
#[derive(Clone, Debug)]
pub enum TypeCheck {
    /// Immutable instantiated argument graph; cloning never copies its descendants.
    Shared(generics::SharedTypeCheck),
    /// A unit-owned declaration lookup, resolved by the evaluator at its use site.
    Declared {
        recipe: usize,
        arguments: Vec<TypeCheck>,
    },
    Unknown,
    /// A lexical parameter in a reusable constraint template. Resolved before checking.
    Parameter {
        block: usize,
        name: PklString,
    },
    /// A method type parameter resolved dynamically from `Environment.method_type_arguments`.
    MethodParameter {
        block: usize,
        index: usize,
        name: PklString,
        span: Span,
    },
    /// Declaration identity and arguments are retained independently of validation.
    NamedAlias {
        declaration: usize,
        name: PklString,
        arguments: Vec<TypeCheck>,
        expanded: Box<TypeCheck>,
        default_origin: Option<Box<RuntimeFrame>>,
    },
    /// Function annotations validate arity; their parameter/result types are metadata.
    Function {
        parameters: Option<Vec<TypeCheck>>,
        result: Box<TypeCheck>,
        syntax: bool,
        parameterized: bool,
    },
    /// Public parameterized VarArgs preserves its argument metadata but rejects
    /// value checking/default acquisition at the corresponding runtime boundary.
    VarArgs {
        element: Box<TypeCheck>,
        span: Span,
    },
    MetaClass(PklString),
    /// Parameterized `Class<T>` type check (Pkl 0.33.0 #1698).
    ClassType(Box<TypeCheck>),
    IntegerAlias {
        name: PklString,
        min: i64,
        max: i64,
    },
    RefDomain,
    Reference {
        domain: Box<TypeCheck>,
        referent: Box<TypeCheck>,
    },
    Any,
    Nothing,
    NonNull,
    Null,
    Boolean,
    Int,
    Float,
    Duration,
    Number,
    String,
    Bytes,
    Collection(crate::heap::CollectionKind),
    /// Abstract `Collection` type, distinct from every concrete heap kind.
    /// An empty argument list is the bare class; a parameterized use has one.
    CollectionBase {
        arguments: Vec<(TypeCheck, Span)>,
    },
    Pair {
        arguments: Vec<(TypeCheck, Span)>,
    },
    ParameterizedCollection {
        kind: crate::heap::CollectionKind,
        arguments: Vec<(TypeCheck, Span)>,
    },
    StringLiteral(PklString),
    Class {
        id: usize,
        name: PklString,
        module: Option<PklString>,
    },
    Nullable(Box<TypeCheck>),
    Alias(Box<TypeCheck>),
    /// Generic aliases themselves participate in upstream union eager classification.
    GenericAlias(Box<TypeCheck>),
    Union {
        /// Pinned AST distinguishes an authored union of string constants.
        string_literals: bool,
        types: Vec<TypeCheck>,
        spans: Vec<Span>,
        labels: Vec<Span>,
        default: Option<usize>,
    },
    Constrained {
        base: Box<TypeCheck>,
        base_span: Span,
        constraints: Vec<ConstraintCode>,
    },
}

#[derive(Clone, Debug)]
pub struct ConstraintCode {
    section: Option<crate::type_source::TypeSourceSection>,
    block: usize,
    /// Actual arguments for this constraint template, possibly referring to an outer template.
    arguments: BTreeMap<PklString, TypeCheck>,
    argument_sources: BTreeMap<PklString, TypeArgumentSource>,
    span: Span,
    module_environment: bool,
    source: crate::source::SourceText,
}

/// Authored source of an instantiated type node, kept separate from type identity.
#[derive(Clone, Debug)]
pub struct TypeArgumentSource {
    pub span: Span,
    pub text: crate::source::SourceText,
}

impl TypeCheck {
    fn unaliased(&self) -> &Self {
        let mut current = self;
        loop {
            match current.resolved() {
                Self::Alias(inner)
                | Self::GenericAlias(inner)
                | Self::NamedAlias {
                    expanded: inner, ..
                } => current = inner,
                ty => return ty,
            }
        }
    }
    pub(crate) fn equivalent(&self, other: &Self) -> bool {
        let mut pending = vec![(self, other)];
        let mut visited = BTreeSet::new();
        while let Some((left, right)) = pending.pop() {
            let left = left.unaliased();
            let right = right.unaliased();
            if std::ptr::eq(left, right) {
                continue;
            }
            if !visited.insert((left as *const Self, right as *const Self)) {
                continue;
            }
            let equal = match (left, right) {
                (Self::MetaClass(a), Self::MetaClass(b)) => a == b,
                (Self::ClassType(a), Self::ClassType(b)) => {
                    pending.push((a, b));
                    true
                }
                (Self::VarArgs { element: a, .. }, Self::VarArgs { element: b, .. }) => {
                    pending.push((a, b));
                    true
                }
                (
                    Self::Function {
                        parameters: a,
                        result: ar,
                        syntax: ac,
                        parameterized: ap,
                    },
                    Self::Function {
                        parameters: b,
                        result: br,
                        syntax: bc,
                        parameterized: bp,
                    },
                ) => {
                    pending.push((ar, br));
                    ac == bc
                        && ap == bp
                        && match (a, b) {
                            (None, None) => true,
                            (Some(a), Some(b)) if a.len() == b.len() => {
                                pending.extend(a.iter().zip(b));
                                true
                            }
                            _ => false,
                        }
                }
                (
                    Self::Reference {
                        domain: ad,
                        referent: ar,
                    },
                    Self::Reference {
                        domain: bd,
                        referent: br,
                    },
                ) => {
                    pending.extend([(ad.as_ref(), bd.as_ref()), (ar.as_ref(), br.as_ref())]);
                    true
                }
                (Self::IntegerAlias { name: a, .. }, Self::IntegerAlias { name: b, .. }) => a == b,
                (Self::Nullable(a), Self::Nullable(b)) => {
                    pending.push((a, b));
                    true
                }
                (Self::StringLiteral(a), Self::StringLiteral(b)) => a == b,
                (Self::Class { id: a, .. }, Self::Class { id: b, .. }) => a == b,
                (Self::Collection(a), Self::Collection(b)) => a == b,
                (Self::Pair { arguments: a }, Self::Pair { arguments: b }) => {
                    pending.extend(a.iter().zip(b).map(|((a, _), (b, _))| (a, b)));
                    a.len() == b.len()
                }
                (Self::CollectionBase { arguments: a }, Self::CollectionBase { arguments: b }) => {
                    // CollectionTypeNode is equivalent only to the same node.
                    a.is_empty() && b.is_empty()
                }
                (
                    Self::ParameterizedCollection {
                        kind: a,
                        arguments: aa,
                    },
                    Self::ParameterizedCollection {
                        kind: b,
                        arguments: ba,
                    },
                ) => {
                    pending.extend(aa.iter().zip(ba).map(|((a, _), (b, _))| (a, b)));
                    a == b && aa.len() == ba.len()
                }
                (
                    Self::Union {
                        types: a,
                        string_literals: al,
                        ..
                    },
                    Self::Union {
                        types: b,
                        string_literals: bl,
                        ..
                    },
                ) => match (al, bl) {
                    (true, true) => {
                        // Java's optimized literal union compares its set of
                        // strings. Order, duplicates and defaults do not affect
                        // whether a lazy collection can reuse this type check.
                        let literals = |types: &[Self]| {
                            types
                                .iter()
                                .map(|ty| match ty.resolved() {
                                    Self::StringLiteral(value) => value.clone(),
                                    _ => unreachable!("literal union metadata"),
                                })
                                .collect::<BTreeSet<_>>()
                        };
                        literals(a) == literals(b)
                    }
                    (false, false) => {
                        // General unions compare ordered child checks; their
                        // default alternatives do not change check equivalence.
                        pending.extend(a.iter().zip(b));
                        a.len() == b.len()
                    }
                    _ => false,
                },
                (Self::Constrained { .. }, Self::Constrained { .. }) => {
                    // Matches upstream `TypeNode$ConstrainedTypeNode.doIsEquivalentTo`:
                    // constrained types are never considered equivalent because constraints
                    // may capture type arguments or lexical bindings.
                    false
                }
                (
                    Self::Unknown
                    | Self::RefDomain
                    | Self::Any
                    | Self::Nothing
                    | Self::NonNull
                    | Self::Null
                    | Self::Boolean
                    | Self::Int
                    | Self::Float
                    | Self::Duration
                    | Self::Number
                    | Self::String
                    | Self::Bytes,
                    _,
                ) => std::mem::discriminant(left) == std::mem::discriminant(right),
                _ => false,
            };
            if !equal {
                return false;
            }
        }
        true
    }
    fn noop(&self) -> bool {
        match self {
            Self::Shared(node) => node.noop(),
            Self::Any | Self::Unknown => true,
            Self::Alias(inner)
            | Self::GenericAlias(inner)
            | Self::NamedAlias {
                expanded: inner, ..
            } => inner.noop(),
            Self::Union { types, .. } => types.iter().all(Self::noop),
            _ => false,
        }
    }
    fn accepts(&self, value: &Value, heap: &Heap) -> bool {
        match self.resolved() {
            Self::Any | Self::Unknown => return true,
            Self::Int => return matches!(value, Value::Int(_)),
            Self::Float => return matches!(value, Value::Float(_)),
            Self::Number => return matches!(value, Value::Int(_) | Value::Float(_)),
            Self::Boolean => return matches!(value, Value::Bool(_)),
            Self::String => return matches!(value, Value::String(_)),
            Self::NonNull => return !value.is_null(),
            Self::Null => return value.is_null(),
            Self::Duration => return matches!(value, Value::Duration(_)),
            Self::Bytes => return matches!(value, Value::Bytes(_)),
            Self::IntegerAlias { min, max, .. } => {
                return matches!(value, Value::Int(i) if i >= min && i <= max);
            }
            Self::StringLiteral(expected) => {
                return matches!(value, Value::String(actual) if actual == expected);
            }
            Self::Nothing | Self::VarArgs { .. } => return false,
            _ => {}
        }
        enum Work<'a> {
            Check(&'a TypeCheck, &'a Value),
            Finish((*const TypeCheck, *const Value)),
            Union(&'a [TypeCheck], &'a Value),
            Reference(&'a TypeCheck, &'a reference::Reference),
        }
        let mut pending = vec![Work::Check(self, value)];
        let mut seen_checked: crate::heap::FastMap<(*const TypeCheck, *const Value), Option<bool>> =
            crate::heap::FastMap::default();
        let mut accepted = false;
        while let Some(work) = pending.pop() {
            let (ty, value) = match work {
                Work::Check(ty, value) => {
                    let resolved = ty.resolved();
                    let key = (resolved as *const TypeCheck, value as *const Value);
                    if let Some(cached) = seen_checked.get(&key) {
                        accepted = cached.unwrap_or(false);
                        continue;
                    }
                    seen_checked.insert(key, None);
                    pending.push(Work::Finish(key));
                    (resolved, value)
                }
                Work::Finish(key) => {
                    seen_checked.insert(key, Some(accepted));
                    continue;
                }
                Work::Union(rest, value) => {
                    if !accepted && let Some((next, rest)) = rest.split_first() {
                        pending.push(Work::Union(rest, value));
                        pending.push(Work::Check(next, value));
                    }
                    continue;
                }
                Work::Reference(referent, reference) => {
                    if accepted {
                        accepted = reference::is_subtype(
                            &reference.referent,
                            &reference::normalize(referent, &PklString::default()),
                            heap,
                        );
                    }
                    continue;
                }
            };
            match ty {
                Self::Nullable(_) if value.is_null() => accepted = true,
                Self::Alias(inner)
                | Self::GenericAlias(inner)
                | Self::Nullable(inner)
                | Self::NamedAlias {
                    expanded: inner, ..
                } => pending.push(Work::Check(inner, value)),
                Self::Union { types, .. } => {
                    accepted = false;
                    pending.push(Work::Union(types, value));
                }
                Self::Reference { domain, referent } => {
                    accepted = false;
                    if let Value::Object(id) = value
                        && let Ok(object) = heap.get(*id)
                        && let Some(reference) = &object.reference()
                    {
                        pending.push(Work::Reference(referent, reference));
                        pending.push(Work::Check(domain, &reference.domain));
                    }
                }
                _ => accepted = ty.accepts_leaf(value, heap),
            }
        }
        accepted
    }
    fn accepts_leaf(&self, value: &Value, heap: &Heap) -> bool {
        match self.resolved() {
            Self::Shared(_) => unreachable!(),
            Self::Declared { .. } => {
                unreachable!("declaration must be resolved before checking a value")
            }
            Self::Any | Self::Unknown => true,
            Self::MetaClass(name) => matches!(
                (name.as_str(), value),
                (Some("TypeAlias"), Value::TypeAlias(_)) | (Some("Class"), Value::Class(_))
            ),
            Self::ClassType(inner) => classes::accepts_class_type(inner, value, heap),
            Self::Function { parameters, .. } => {
                matches!(value, Value::Function(id) if heap.get(*id).is_ok_and(|object| parameters.as_ref().is_none_or(|parameters| object.function.as_ref().is_some_and(|function| function.arity == parameters.len()) || object.native_function().is_some_and(|function| parameters.len() == match function.name.as_ref() { "Reference" => 3, "containsKey" | "getOrNull" | "contains" => 1, _ => 0 }))))
            }
            Self::RefDomain => Self::Class {
                module: None,
                id: reference::DOMAIN_ID,
                name: "Domain".into(),
            }
            .accepts(value, heap),
            Self::IntegerAlias { min, max, .. } => {
                matches!(value,Value::Int(i) if i>=min && i<=max)
            }
            Self::Nothing | Self::VarArgs { .. } => false,
            Self::NonNull => !value.is_null(),
            Self::Null => value.is_null(),
            Self::Boolean => matches!(value, Value::Bool(_)),
            Self::Int => matches!(value, Value::Int(_)),
            Self::Float => matches!(value, Value::Float(_)),
            Self::Duration => matches!(value, Value::Duration(_)),
            Self::Number => matches!(value, Value::Int(_) | Value::Float(_)),
            Self::String => matches!(value, Value::String(_)),
            Self::Bytes => matches!(value, Value::Bytes(_)),
            Self::Pair { .. } => {
                matches!(value, Value::Object(id) if heap.get(*id).is_ok_and(|o|o.pair().is_some()))
            }
            Self::Collection(kind) => {
                matches!(value, Value::Object(id) if heap.get(*id).is_ok_and(|object| object.collection_kind == *kind && object.foreign_map_entry().is_none() && !object.is_module && object.reference().is_none() && !object.ref_module()) && collections::is_typed_class(heap, *id).is_ok_and(|typed| !typed))
            }
            Self::ParameterizedCollection { kind, .. } => {
                Self::Collection(*kind).accepts(value, heap)
            }
            Self::CollectionBase { .. } => {
                Self::Collection(crate::heap::CollectionKind::List).accepts(value, heap)
                    || Self::Collection(crate::heap::CollectionKind::Set).accepts(value, heap)
            }
            Self::Class { id, .. } => classes::accepts_nominal(*id, value, heap),
            Self::StringLiteral(expected) => {
                matches!(value, Value::String(actual) if actual == expected)
            }
            Self::Nullable(_)
            | Self::Alias(_)
            | Self::GenericAlias(_)
            | Self::NamedAlias { .. }
            | Self::Union { .. }
            | Self::Reference { .. } => unreachable!("structural accepts task"),
            Self::Constrained { .. } | Self::Parameter { .. } | Self::MethodParameter { .. } => {
                false
            }
        }
    }
}

/// Source metadata is parallel to bytecode, so diagnostics add no VM dispatches.
#[derive(Clone, Debug, Default)]
pub struct BlockMetadata {
    /// Compiling unit. An explicit source replacement may detach declaration
    /// provenance from this unit while preserving its executable code index.
    pub unit: Option<crate::modules::UnitId>,
    /// Bind the actual module input as the lexical receiver of a source entry.
    pub module_receiver_input: Option<usize>,
    pub source: Option<Arc<crate::value::RuntimeSource>>,
    pub hidden: bool,
    /// The Java shared glob member root has an empty qualified diagnostic name.
    pub(crate) anonymous_root: bool,
    pub(crate) stdlib_bootstrap: bool,
    pub(crate) constant_member: bool,
    /// True when the authored property body is a parse-time constant (including
    /// `List(...)`/`Set(...)`/`Map(...)` literals), matching Java's `VmUtils.insertStackFrame`.
    pub(crate) constant_body: bool,
    pub spans: Vec<Option<Span>>,
    pub member: PklString,
    pub declaration: Option<Span>,
    pub member_span: Option<Span>,
    pub value_span: Option<Span>,
    pub property_typecheck: Option<usize>,
    /// Local properties authored in object bodies check in their member root.
    /// Module/class properties use a separate PropertyTypeNode call, even local ones.
    pub inline_property_typecheck: bool,
    pub(crate) amendment: bool,
    /// The synthetic super read in `name { ... }` has no Java source section.
    pub(crate) amendment_parent_span: Option<Span>,
    /// Inferred element/entry parents use a source-less ApplyVmFunction1Node.
    /// Keep `(new_span, full_object_literal_span, is_empty)` so evaluation errors
    /// point at `new` while `checkIsInstantiable` falls back to `callerNode` (`new {}`)
    /// under Apple Pkl 0.33.0 (#1916).
    pub(crate) inferred_entry_parent_spans: Vec<(Span, Span, bool)>,
    pub(crate) fixed_span: Option<Span>,
    pub(crate) const_span: Option<Span>,
    pub(crate) initialization_error: Option<RuntimeError>,
    pub(crate) method_signature: Option<(PklString, usize)>,
    pub(crate) method_arities: BTreeMap<usize, usize>,
    pub(crate) call_comparison_lhs: BTreeMap<usize, PklString>,
    pub(crate) type_parameter_count: usize,
    pub(crate) method_parameter_types: Vec<TypeCheck>,
    pub(crate) method_parameter_sources: Vec<Option<TypeArgumentSource>>,
    pub(crate) let_scopes: Vec<LetScope>,
    pub(crate) amendment_parent_scopes: Vec<AmendmentParentScope>,
    pub(crate) constraint_root: Option<Span>,
    pub(crate) inline_constraint: bool,
    pub(crate) type_casts: Vec<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct LetScope {
    body: std::ops::Range<usize>,
    frame: RuntimeFrame,
    writes_slot: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct AmendmentParentScope {
    body: std::ops::Range<usize>,
    frame: RuntimeFrame,
}

type ExtraDeclarationSources = Vec<(
    std::ops::Range<usize>,
    Arc<[(usize, crate::syntax::DeclarationSource)]>,
)>;
type ConversionBlocksMap = BTreeMap<(&'static str, &'static str), (usize, usize)>;

#[derive(Clone, Debug, Default)]
struct PrimitiveMethodsMap(crate::heap::FastMap<Box<str>, crate::heap::FastMap<Box<str>, usize>>);

impl PrimitiveMethodsMap {
    fn from_entries(entries: BTreeMap<(Arc<str>, Arc<str>), usize>) -> Self {
        let mut outer: crate::heap::FastMap<Box<str>, crate::heap::FastMap<Box<str>, usize>> =
            crate::heap::FastMap::default();
        for ((class, name), block) in entries {
            outer
                .entry(Box::<str>::from(class.as_ref()))
                .or_default()
                .insert(Box::<str>::from(name.as_ref()), block);
        }
        Self(outer)
    }

    #[inline]
    fn get(&self, class: &str, name: &str) -> Option<usize> {
        self.0.get(class)?.get(name).copied()
    }

    #[inline]
    fn expect(&self, class: &str, name: &str) -> usize {
        self.get(class, name)
            .unwrap_or_else(|| panic!("missing primitive block {class}.{name}"))
    }
}

pub(super) const MIN_GC_THRESHOLD: usize = 32_768;

pub(crate) type ClassDeclarationMap = BTreeMap<usize, (crate::modules::UnitId, PklString, bool)>;

type ConstraintOriginsMap = BTreeMap<usize, (Vec<RuntimeFrame>, Vec<RuntimeFrame>)>;

#[derive(Clone, Debug)]
pub struct Program {
    /// Immutable declaration source descriptors keyed by compiled member body.
    /// ModuleUnit.syntax retains type/annotation recipes without forcing values.
    pub declaration_sources: BTreeMap<usize, crate::syntax::DeclarationSource>,
    base_declaration_sources: Option<Arc<BTreeMap<usize, crate::syntax::DeclarationSource>>>,
    extra_declaration_sources: ExtraDeclarationSources,
    reflection_annotations: BTreeMap<(PklString, Span), usize>,
    base_reflection_annotations: Option<Arc<BTreeMap<(PklString, Span), usize>>>,
    pub(crate) units: CodeStorage<modules::ModuleUnit>,
    next_declaration: usize,
    type_recipes: CodeStorage<type_resolution::TypeRecipe>,
    alias_definitions: BTreeMap<usize, type_resolution::AliasDefinition>,
    base_alias_definitions: Option<Arc<BTreeMap<usize, type_resolution::AliasDefinition>>>,
    pub module_name: PklString,
    pub module_template: Option<usize>,
    /// Imports, classes and aliases exist before module annotation evaluation.
    pub(crate) initial_module_members: Vec<Member>,
    pub blocks: CodeStorage<Vec<Instruction>>,
    pub metadata: CodeStorage<BlockMetadata>,
    pub objects: CodeStorage<Vec<Member>>,
    builtin_objects: Arc<Vec<Vec<Member>>>,
    builtin_block_range: std::ops::Range<usize>,
    pub entry: usize,
    pub(crate) reference_render_block: usize,
    pub(crate) reference_constructor_block: usize,
    pub(crate) typed_string_block: usize,
    pub(crate) string_repeat_block: usize,
    pub(crate) collection_join_blocks: [usize; 4],
    collection_every_blocks: [usize; 5],
    collection_transform_blocks: [usize; 37],
    collection_projection_blocks: [usize; 16],
    conversion_blocks: Arc<ConversionBlocksMap>,
    conversion_delegate_block: usize,
    object_default_block: usize,
    object_default_property_blocks: [usize; 3],
    null_constructor_block: usize,
    pub(crate) string_encode_block: usize,
    pub(crate) pair_constructor_block: usize,
    primitive_methods: Arc<PrimitiveMethodsMap>,
    pub(crate) list_fold_block: usize,
    pub(crate) map_put_block: usize,
    pub(crate) amended_function_block: usize,
    pub(crate) identity_mixin_block: usize,
    pub(crate) public_warm_blocks: [usize; 8],
    pub(crate) base_mixin_declaration: Option<usize>,
    pub(crate) access_members: Arc<Vec<Member>>,
    pub(crate) builtin_members: Arc<BTreeMap<usize, Vec<Member>>>,
    pub(crate) class_declarations: ClassDeclarationMap,
    pub(crate) base_class_declarations: Option<Arc<ClassDeclarationMap>>,
    pub(crate) constraint_origins: ConstraintOriginsMap,
    pub(crate) base_constraint_origins: Option<Arc<ConstraintOriginsMap>>,
    pub(crate) base_full_metadata_loaded: bool,
    pub(crate) base_reflection_annotations_loaded: bool,
    pub(crate) require_base_full_metadata: bool,
}

impl Program {
    #[inline]
    pub(crate) fn declaration_source(
        &self,
        code: usize,
    ) -> Option<&crate::syntax::DeclarationSource> {
        if let Some(found) = self.declaration_sources.get(&code) {
            return Some(found);
        }
        for (range, entries) in &self.extra_declaration_sources {
            if range.contains(&code)
                && let Ok(idx) = entries.binary_search_by_key(&code, |(k, _)| *k)
            {
                return Some(&entries[idx].1);
            }
        }
        self.base_declaration_sources
            .as_ref()
            .and_then(|base| base.get(&code))
    }

    #[inline]
    pub(crate) fn reflection_annotation(&self, key: &(PklString, Span)) -> Option<usize> {
        self.reflection_annotations.get(key).copied().or_else(|| {
            self.base_reflection_annotations
                .as_ref()
                .and_then(|base| base.get(key).copied())
        })
    }

    #[inline]
    fn alias_definition(&self, id: usize) -> Option<&type_resolution::AliasDefinition> {
        self.alias_definitions.get(&id).or_else(|| {
            self.base_alias_definitions
                .as_ref()
                .and_then(|base| base.get(&id))
        })
    }

    #[inline]
    pub(crate) fn class_declaration(
        &self,
        id: usize,
    ) -> Option<&(crate::modules::UnitId, PklString, bool)> {
        self.class_declarations.get(&id).or_else(|| {
            self.base_class_declarations
                .as_ref()
                .and_then(|base| base.get(&id))
        })
    }

    /// Cached immutable baseline `Program` built with no initial user blocks.
    pub(crate) fn empty_shared() -> Arc<Self> {
        static EMPTY: std::sync::OnceLock<Arc<Program>> = std::sync::OnceLock::new();
        EMPTY
            .get_or_init(|| Arc::new(Self::build_uncached(Vec::new())))
            .clone()
    }

    /// Cached baseline `Program` for `SourceSession::module_evaluator` and `ReplSession::new`
    /// (`vec![vec![Instruction::Return]]`).
    pub(crate) fn session_shared() -> Arc<Self> {
        static SESSION: std::sync::OnceLock<Arc<Program>> = std::sync::OnceLock::new();
        SESSION
            .get_or_init(|| Arc::new(Self::build_uncached(vec![vec![Instruction::Return]])))
            .clone()
    }

    pub fn new(blocks: Vec<Vec<Instruction>>) -> Self {
        if blocks.is_empty() {
            return (*Self::empty_shared()).clone();
        }
        Self::build_uncached(blocks)
    }

    pub(super) fn build_uncached(mut blocks: Vec<Vec<Instruction>>) -> Self {
        blocks.reserve(520);
        let builtin_start = blocks.len();
        let reference_render_block = blocks.len();
        blocks.push(vec![
            Instruction::LoadLocal(0),
            Instruction::ReferenceRenderMethod,
            Instruction::PrepareMethodCall {
                lookup: 1,
                arity: 0,
                after_arguments: false,
            },
            Instruction::LoadLocal(0),
            Instruction::Call {
                arity: 1,
                method: true,
            },
            Instruction::CheckType(Box::new(TypeCheck::String)),
            Instruction::Return,
        ]);
        let typed_string_block = blocks.len();
        blocks.push(vec![
            Instruction::LoadLocal(0),
            Instruction::GetMethod("toString".into()),
            Instruction::PrepareMethodCall {
                lookup: 1,
                arity: 0,
                after_arguments: false,
            },
            Instruction::Call {
                arity: 0,
                method: true,
            },
            Instruction::Return,
        ]);
        let mut metadata = Vec::with_capacity(blocks.len().max(520));
        metadata.resize_with(blocks.len(), BlockMetadata::default);
        let source = crate::stdlib_sources::reference();
        let expression = "getDomain().renderReference(this)";
        let start = source
            .text
            .find(expression)
            .expect("pinned reference render expression");
        let span = Span::new(start, start + expression.len());
        let return_start = source
            .text
            .find("function toString(): String")
            .expect("reference method")
            + "function toString(): ".len();
        metadata[reference_render_block] = BlockMetadata {
            source: Some(source),
            spans: vec![
                Some(span),
                Some(span),
                Some(span),
                Some(span),
                Some(span),
                Some(Span::new(return_start, return_start + 6)),
                None,
            ],
            member: "#Reference.toString".into(),
            declaration: Some(Span::new(
                return_start - "function toString(): ".len(),
                return_start + 6,
            )),
            ..BlockMetadata::default()
        };
        let access_members = reference::access_members(&mut blocks, &mut metadata);
        let mut builtin_members = annotations::builtin_members(&mut blocks, &mut metadata);
        builtin_members.extend(resources::builtin_members(&mut blocks, &mut metadata));
        let mut objects = Vec::new();
        builtin_members.extend(output::builtin_members(
            &mut blocks,
            &mut metadata,
            &mut objects,
        ));
        builtin_members.extend(classes::ordinary_members(&mut blocks, &mut metadata));
        builtin_members.extend(regex::builtin_members(&mut blocks, &mut metadata));
        builtin_members.extend(reflection::builtin_members(&mut blocks, &mut metadata));
        builtin_members.extend(syntax_stdlib::builtin_members(&mut blocks, &mut metadata));
        builtin_members.extend(reference::builtin_members(&mut blocks, &mut metadata));
        let reference_constructor_block = reference::constructor_block(&mut blocks, &mut metadata);
        let string_repeat_block = strings::repeat_block(&mut blocks, &mut metadata);
        let collection_join_blocks = collections::join_blocks(&mut blocks, &mut metadata);
        let collection_transform_blocks = collection_transforms::blocks(&mut blocks, &mut metadata);
        let collection_projection_blocks =
            collection_transforms::projection_blocks(&mut blocks, &mut metadata);
        let mut conversion_blocks = collection_conversions::blocks(&mut blocks, &mut metadata);
        conversion_blocks.extend(object_lookups::blocks(&mut blocks, &mut metadata));
        let object_default_property_blocks =
            object_lookups::default_blocks(&mut blocks, &mut metadata);
        let object_default_block = blocks.len();
        blocks.push(vec![Instruction::ObjectDefault, Instruction::Return]);
        metadata.push(BlockMetadata {
            spans: vec![None; 2],
            ..Default::default()
        });
        let conversion_delegate_block = blocks.len();
        blocks.push(vec![
            Instruction::ReadConversionProperty,
            Instruction::Return,
        ]);
        metadata.push(BlockMetadata {
            spans: vec![None; 2],
            ..Default::default()
        });
        let null_constructor_block = null::constructor_block(&mut blocks, &mut metadata);
        let string_encode_block = strings::encode_block(&mut blocks, &mut metadata);
        let pair_constructor_block = pair::constructor_block(&mut blocks, &mut metadata);
        let primitive_methods = primitives::blocks(&mut blocks, &mut metadata);
        let (amended_function_block, identity_mixin_block) =
            amendment::blocks(&mut blocks, &mut metadata);
        let collection_every_blocks =
            collection_transforms::every_blocks(&mut blocks, &mut metadata);
        let mut push_warm_block = |code: Vec<Instruction>| {
            let id = blocks.len();
            let len = code.len();
            blocks.push(code);
            metadata.push(BlockMetadata {
                spans: vec![None; len],
                ..Default::default()
            });
            id
        };
        let public_warm_blocks = [
            // 0: output.text
            push_warm_block(vec![
                Instruction::Input(0),
                Instruction::GetMember("output".into()),
                Instruction::CheckModuleOutput,
                Instruction::GetMember("text".into()),
                Instruction::Return,
            ]),
            // 1: output.bytes
            push_warm_block(vec![
                Instruction::Input(0),
                Instruction::GetMember("output".into()),
                Instruction::CheckModuleOutput,
                Instruction::GetMember("bytes".into()),
                Instruction::Return,
            ]),
            // 2: load module
            push_warm_block(vec![Instruction::Input(0), Instruction::Return]),
            // 3: pkl-binary module
            push_warm_block(vec![
                Instruction::Input(0),
                Instruction::EncodePklBinary,
                Instruction::Return,
            ]),
            // 4: pkl-binary output.text
            push_warm_block(vec![
                Instruction::Input(0),
                Instruction::GetMember("output".into()),
                Instruction::CheckModuleOutput,
                Instruction::GetMember("text".into()),
                Instruction::EncodePklBinary,
                Instruction::Return,
            ]),
            // 5: pkl-binary output.value
            push_warm_block(vec![
                Instruction::Input(0),
                Instruction::GetMember("output".into()),
                Instruction::CheckModuleOutput,
                Instruction::GetMember("value".into()),
                Instruction::EncodePklBinary,
                Instruction::Return,
            ]),
            // 6: pkl-binary output.bytes
            push_warm_block(vec![
                Instruction::Input(0),
                Instruction::GetMember("output".into()),
                Instruction::CheckModuleOutput,
                Instruction::GetMember("bytes".into()),
                Instruction::EncodePklBinary,
                Instruction::Return,
            ]),
            // 7: encode already-pushed query value
            push_warm_block(vec![Instruction::EncodePklBinary, Instruction::Return]),
        ];
        let builtin_end = blocks.len();
        Self {
            units: CodeStorage::default(),
            declaration_sources: BTreeMap::new(),
            base_declaration_sources: None,
            extra_declaration_sources: Vec::new(),
            reflection_annotations: BTreeMap::new(),
            base_reflection_annotations: None,
            next_declaration: 0,
            type_recipes: CodeStorage::default(),
            alias_definitions: BTreeMap::new(),
            base_alias_definitions: None,
            module_name: PklString::default(),
            module_template: None,
            initial_module_members: Vec::new(),
            metadata: metadata.into(),
            blocks: blocks.into(),
            objects: CodeStorage::default(),
            builtin_objects: Arc::new(objects),
            builtin_block_range: builtin_start..builtin_end,
            entry: 0,
            reference_render_block,
            reference_constructor_block,
            typed_string_block,
            string_repeat_block,
            collection_join_blocks,
            collection_every_blocks,
            collection_transform_blocks,
            collection_projection_blocks,
            conversion_blocks: Arc::new(conversion_blocks),
            conversion_delegate_block,
            object_default_block,
            object_default_property_blocks,
            null_constructor_block,
            string_encode_block,
            pair_constructor_block,
            list_fold_block: primitive_methods
                .get("List", "fold")
                .expect("List.fold primitive block"),
            map_put_block: primitive_methods
                .get("Map", "put")
                .expect("Map.put primitive block"),
            primitive_methods: Arc::new(primitive_methods),
            amended_function_block,
            identity_mixin_block,
            public_warm_blocks,
            base_mixin_declaration: None,
            access_members: Arc::new(access_members),
            builtin_members: Arc::new(builtin_members),
            class_declarations: BTreeMap::new(),
            base_class_declarations: None,
            constraint_origins: BTreeMap::new(),
            base_constraint_origins: None,
            base_full_metadata_loaded: false,
            base_reflection_annotations_loaded: false,
            require_base_full_metadata: false,
        }
    }

    fn seal_code_segment(&mut self) {
        self.blocks.seal();
        self.metadata.seal();
        self.objects.seal();
        self.units.seal();
        self.type_recipes.seal();
    }

    fn align_metadata(&mut self) -> Result<(), RuntimeError> {
        let missing = self.metadata.next_id() < self.blocks.next_id();
        while self.metadata.next_id() < self.blocks.next_id() {
            self.metadata.try_push(BlockMetadata::default())?;
        }
        if self.metadata.next_id() != self.blocks.next_id() {
            return Err(invalid("misaligned executable metadata"));
        }
        if missing {
            // Missing raw-adapter provenance precedes the current compiler
            // transaction and must not share its retirement segment.
            self.metadata.seal();
        }
        Ok(())
    }

    pub(crate) fn alloc_block(
        &mut self,
        code: Vec<Instruction>,
        metadata: BlockMetadata,
    ) -> Result<usize, RuntimeError> {
        self.align_metadata()?;
        self.blocks.check_allocation()?;
        self.metadata.check_allocation()?;
        let id = self.blocks.try_push(code)?;
        let metadata_id = self.metadata.try_push(metadata)?;
        debug_assert_eq!(id, metadata_id);
        Ok(id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadRequest {
    pub id: u64,
    /// Authored operand, before a Host profile's URI parsing and resolution.
    pub uri: PklString,
    /// The read declaration's original ModuleKey URI when associated with a
    /// registered unit; otherwise its explicit source URI. This is independent
    /// of the caller and is never replaced by the canonical resolved key.
    pub module_uri: Option<PklString>,
    /// Prepared URI from a successful declaration-ModuleKey resolution.
    pub resolved_uri: Option<PklString>,
    /// Only an absent resource becomes null; parse, policy and reader errors propagate.
    pub nullable: bool,
}

impl ReadRequest {
    /// Resolved URI delivered to the reader. URI semantics remain in the engine.
    pub fn resolved_uri(&self) -> Result<PklString, RuntimeError> {
        crate::host::resources::resolved_uri(self)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum VmPoll {
    Ready(Result<Value, RuntimeError>),
    Pending(ReadRequest),
    Log(LogRequest),
    TransformFrame(FrameTransformRequest),
    Module(crate::modules::ModuleRequest),
    Glob(crate::glob::GlobRequest),
    Yielded,
}

#[derive(Clone)]
struct Force {
    entry: bool,
    /// The actual argument of the member call, not its declaration key.
    entry_probe: Option<Value>,
    publishing_cache: bool,
    stolen_cache_value: bool,
    stolen_cast: Option<Box<mapping_ops::CastFailure>>,
    receiver: ObjectId,
    owner: ObjectId,
    name: PklString,
    cache: Option<CacheKey>,
    /// A nonlocal const read acquires and checks its value at the prototype owner.
    /// Only its successful result is copied into the original receiver cache.
    const_receiver: Option<Box<(ObjectId, CacheKey)>>,
    method: bool,
    inherited_types: Vec<(TypeCheck, Span, PklString, ObjectId)>,
    collection_casts: Vec<crate::heap::CollectionCast>,
    skip_typecheck: bool,
}

struct Frame {
    guest_catch: Option<guest_exceptions::GuestCatch>,
    block: usize,
    pc: usize,
    base: usize,
    environment: Environment,
    force: Option<Box<Force>>,
    lambda: bool,
    type_run: Option<Box<TypeRun>>,
    type_resolution: Option<Box<type_resolution::DeclaredRun>>,
    generic_default: Option<Box<generics::GenericDefaultRun>>,
    equality_run: Option<Box<equality::EqualityRun>>,
    deep_force: Option<Box<forcing::ForceRun>>,
    warning: Option<deprecation::PendingWarning>,
    module_warning_pending: bool,
    method_call_site: Option<Box<deprecation::CallSite>>,
    pcf_render: Option<Box<rendering::RenderRun>>,
    json_parse: Option<Box<json_parser::Run>>,
    yaml_parse: Option<Box<yaml_parser::Run>>,
    collection_join: Option<Box<collections::JoinRun>>,
    collection_transform: Option<Box<collection_transforms::TransformRun>>,
    set_order: Option<Box<set_order::Run>>,
    set_sequence: Option<Box<set_sequence::Run>>,
    list_ops: Option<Box<list_ops::Run>>,
    string_transform: Option<Box<string_transforms::Run>>,
    int_seq_run: Option<Box<int_seq::Run>>,
    lazy_collection_run: Option<Box<lazy_collections::Run>>,
    mapping_lookup: Option<Box<mapping_ops::LookupRun>>,
    mapping_keys: Option<Box<mapping_ops::KeysRun>>,
    reflection: Option<Box<reflection::Run>>,
    analysis: Option<Box<analyze::Run>>,
    net_run: Option<Box<net::Run>>,
    syntax_run: Option<Box<syntax_stdlib::Run>>,
    conversion_run: Option<Box<collection_conversions::Run>>,
    collection_addition: Option<Box<collection_addition::Run>>,
    function_owner: Option<ObjectId>,
    amendment_arguments: Option<Vec<Value>>,
    amendment_end: Option<usize>,
    prepared_hashes: Option<Vec<Value>>,
    key_search: Option<Box<equality::KeySearch>>,
    return_to_type: bool,
    diagnostic_member: Option<PklString>,
    callsite_hidden: bool,
    fast_call_frame: bool,
    captured_locals_len: usize,
    builders: Vec<ObjectId>,
    generator_scopes: Vec<identity::GeneratorScope>,
    active_method_calls: Vec<ActiveMethodCall>,
    module_load: Option<Box<modules::ModuleRun>>,
    uri_resolution: Option<Box<uri_resolution::Resolution>>,
    glob: Option<Box<glob::Run>>,
    module_receiver: Option<ObjectId>,
    initializing_alias: Option<usize>,
    benchmark_restore: Option<Box<platform::OutputBenchmarkRestore>>,
}

impl Frame {
    fn new_empty(block: usize, pc: usize, base: usize, environment: Environment) -> Box<Self> {
        Box::new(Self {
            guest_catch: None,
            block,
            pc,
            base,
            environment,
            force: None,
            lambda: false,
            type_run: None,
            type_resolution: None,
            generic_default: None,
            equality_run: None,
            deep_force: None,
            warning: None,
            module_warning_pending: false,
            method_call_site: None,
            pcf_render: None,
            json_parse: None,
            yaml_parse: None,
            collection_join: None,
            collection_transform: None,
            set_order: None,
            set_sequence: None,
            list_ops: None,
            string_transform: None,
            int_seq_run: None,
            lazy_collection_run: None,
            mapping_lookup: None,
            mapping_keys: None,
            reflection: None,
            analysis: None,
            net_run: None,
            syntax_run: None,
            conversion_run: None,
            collection_addition: None,
            function_owner: None,
            amendment_arguments: None,
            amendment_end: None,
            prepared_hashes: None,
            key_search: None,
            return_to_type: false,
            diagnostic_member: None,
            callsite_hidden: false,
            fast_call_frame: false,
            captured_locals_len: 0,
            builders: Vec::new(),
            generator_scopes: Vec::new(),
            active_method_calls: Vec::new(),
            module_load: None,
            uri_resolution: None,
            glob: None,
            module_receiver: None,
            initializing_alias: None,
            benchmark_restore: None,
        })
    }

    #[inline]
    fn has_pending_run(&self) -> bool {
        self.glob.is_some()
            || self.guest_catch.is_some()
            || self.type_resolution.is_some()
            || self.module_load.is_some()
            || self.generic_default.is_some()
            || self.equality_run.is_some()
            || self.type_run.is_some()
            || self.reflection.is_some()
            || self.analysis.is_some()
            || self.net_run.is_some()
            || self.syntax_run.is_some()
            || self.deep_force.is_some()
            || self.yaml_parse.is_some()
            || self.json_parse.is_some()
            || self.pcf_render.is_some()
            || self.collection_join.is_some()
            || self
                .force
                .as_ref()
                .is_some_and(|force| force.stolen_cast.is_some())
    }

    #[inline]
    fn is_fast_returnable(&self) -> bool {
        self.force.is_none() && self.is_fast_returnable_common()
    }

    #[inline]
    fn is_fast_returnable_common(&self) -> bool {
        !self.return_to_type
            && self.amendment_arguments.is_none()
            && self.builders.is_empty()
            && self.generator_scopes.is_empty()
            && self.active_method_calls.is_empty()
            && self.warning.is_none()
            && !self.module_warning_pending
            && self.method_call_site.is_none()
            && self.diagnostic_member.is_none()
            && self.uri_resolution.is_none()
            && self.module_receiver.is_none()
            && self.key_search.is_none()
            && self.collection_transform.is_none()
            && self.set_order.is_none()
            && self.set_sequence.is_none()
            && self.list_ops.is_none()
            && self.string_transform.is_none()
            && self.int_seq_run.is_none()
            && self.lazy_collection_run.is_none()
            && self.mapping_lookup.is_none()
            && self.mapping_keys.is_none()
            && self.conversion_run.is_none()
            && self.collection_addition.is_none()
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline)]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn fast_reset_for_pool(&mut self) {
        self.environment.locals.clear();
        self.environment.local_owners.clear();
        self.environment.copy_locals.clear();
        self.environment.restore_for_bindings = false;
        self.environment.this_value = None;
        self.environment.outer_value = None;
        self.environment.custom_this = None;
        self.environment.executable_owner = None;
        self.environment.code_owner = None;
        if !self.environment.type_arguments.is_empty() {
            self.environment.type_arguments.clear();
        }
        if !self.environment.type_argument_sources.is_empty() {
            self.environment.type_argument_sources.clear();
        }
        if !self.environment.method_type_arguments.is_empty() {
            self.environment.method_type_arguments.clear();
        }
        self.environment.scopes = crate::heap::ScopeList::default();
        self.lambda = false;
        self.function_owner = None;
        self.amendment_end = None;
        self.callsite_hidden = false;
        self.fast_call_frame = false;
        self.captured_locals_len = 0;
        debug_assert!(
            !self.has_pending_run() && self.is_fast_returnable() && self.prepared_hashes.is_none()
        );
    }

    fn reset_for_pool(&mut self) {
        self.guest_catch = None;
        self.block = 0;
        self.pc = 0;
        self.base = 0;
        self.environment.locals.clear();
        self.environment.local_owners.clear();
        self.environment.copy_locals.clear();
        self.environment.restore_for_bindings = false;
        self.environment.this_value = None;
        self.environment.outer_value = None;
        self.environment.custom_this = None;
        self.environment.executable_owner = None;
        self.environment.code_owner = None;
        self.environment.type_arguments.clear();
        self.environment.type_argument_sources.clear();
        self.environment.method_type_arguments.clear();
        self.environment.scopes = crate::heap::ScopeList::default();
        self.force = None;
        self.lambda = false;
        self.type_run = None;
        self.type_resolution = None;
        self.generic_default = None;
        self.equality_run = None;
        self.deep_force = None;
        self.warning = None;
        self.module_warning_pending = false;
        self.method_call_site = None;
        self.pcf_render = None;
        self.json_parse = None;
        self.yaml_parse = None;
        self.collection_join = None;
        self.collection_transform = None;
        self.set_order = None;
        self.set_sequence = None;
        self.list_ops = None;
        self.string_transform = None;
        self.int_seq_run = None;
        self.lazy_collection_run = None;
        self.mapping_lookup = None;
        self.mapping_keys = None;
        self.reflection = None;
        self.analysis = None;
        self.net_run = None;
        self.syntax_run = None;
        self.conversion_run = None;
        self.collection_addition = None;
        self.function_owner = None;
        self.amendment_arguments = None;
        self.amendment_end = None;
        self.prepared_hashes = None;
        self.key_search = None;
        self.return_to_type = false;
        self.diagnostic_member = None;
        self.callsite_hidden = false;
        self.fast_call_frame = false;
        self.captured_locals_len = 0;
        self.builders.clear();
        self.generator_scopes.clear();
        self.active_method_calls.clear();
        self.module_load = None;
        self.uri_resolution = None;
        self.glob = None;
        self.module_receiver = None;
    }

    fn hides_callsite(&self) -> bool {
        self.callsite_hidden
            || self.force.as_ref().is_some_and(|force| force.stolen_cache_value)
            // Module initialization is invoked from ModuleCache without a guest
            // call node. Resolve failures still originate at the ImportNode.
            || self.module_load.as_ref().is_some_and(|run| run.initializing)
            || self
                .deep_force
                .as_deref()
                .is_some_and(forcing::ForceRun::is_trace)
    }
}

#[derive(Clone)]
pub(crate) enum PendingRequest {
    Read(ReadRequest),
    Log(LogRequest),
    TransformFrame(Box<frame_transformation::PendingTransform>),
    Module(crate::modules::ModuleRequest),
    Glob(crate::glob::GlobRequest),
}
impl PendingRequest {
    fn id(&self) -> u64 {
        match self {
            Self::Read(request) => request.id,
            Self::Log(request) => request.id,
            Self::TransformFrame(pending) => pending.request.id,
            Self::Module(request) => request.id,
            Self::Glob(request) => request.id,
        }
    }
    fn poll(&self) -> VmPoll {
        match self {
            Self::Read(request) => VmPoll::Pending(request.clone()),
            Self::Log(request) => VmPoll::Log(request.clone()),
            Self::TransformFrame(pending) => VmPoll::TransformFrame(pending.request.clone()),
            Self::Module(request) => VmPoll::Module(request.clone()),
            Self::Glob(request) => VmPoll::Glob(request.clone()),
        }
    }
}

// Keep Host wait/resume transitions allocation-free. The inline footprint also
// applies to suspended contexts; measure that tradeoff before changing layout.
#[allow(clippy::large_enum_variant)]
enum State {
    Idle,
    Running,
    Waiting(PendingRequest),
    Finished(Result<Value, RuntimeError>),
    Closed,
}

#[derive(Clone)]
struct CachedQuery {
    unit: crate::modules::UnitId,
    expression: PklString,
    raw_value: bool,
    power_assertions: bool,
    entry: usize,
    owner: ExecutableOwnerId,
}

pub(crate) enum WarmPublicOp<'a> {
    OutputText,
    OutputBytes,
    LoadModule,
    PklBinaryModule,
    PklBinaryOutputText,
    PklBinaryOutputValue,
    PklBinaryOutputBytes,
    Query {
        expression: &'a str,
        raw_value: bool,
        encode_pkl_binary: bool,
    },
}

struct SuspendedContext {
    public_primary: Option<ObjectId>,
    /// Caller locations captured at the Host boundary, innermost first. The
    /// pending reader has no language call node for a callback evaluation.
    diagnostic_callers: Vec<RuntimeFrame>,
    #[allow(clippy::vec_box)]
    frames: Vec<Box<Frame>>,
    stack: identity::OperandStack,
    inputs: Vec<Value>,
    state: State,
}

#[inline]
fn block_hash_slot(block: usize, shift: u32) -> usize {
    #[cfg(target_pointer_width = "64")]
    const MULT: usize = 0x9E37_79B9_7F4A_7C15;
    #[cfg(not(target_pointer_width = "64"))]
    const MULT: usize = 0x9E37_79B9;
    block.wrapping_mul(MULT) >> shift
}

/// Block-ID-indexed table of static executable owners (`O(1)` lookup on hot paths),
/// with a copy-on-write frozen dense `pkl:base` prefix shared across fresh evaluators
/// and a compact Fibonacci-hashed open-addressed local table whose memory stays `O(live)`
/// even when dynamic block IDs advance monotonically across long-lived sessions.
#[derive(Clone, Default)]
pub(super) struct ExecutableRoots {
    base: Option<Arc<[Option<ExecutableOwnerId>]>>,
    base_len: usize,
    base_count: usize,
    base_overrides: Vec<(usize, ExecutableOwnerId)>,
    local_slots: Vec<Option<(usize, ExecutableOwnerId)>>,
    local_count: usize,
}

impl ExecutableRoots {
    #[inline]
    pub(super) fn new() -> Self {
        Self::default()
    }
    pub(super) fn freeze_base(&mut self) {
        if self.base.is_none() && self.local_count > 0 {
            let max_block = self
                .local_slots
                .iter()
                .flatten()
                .map(|(block, _)| *block)
                .max()
                .unwrap_or(0);
            let mut dense = vec![None; max_block + 1];
            for &(block, owner) in self.local_slots.iter().flatten() {
                dense[block] = Some(owner);
            }
            self.base_len = dense.len();
            self.base_count = self.local_count;
            self.base = Some(Arc::from(dense));
            self.base_overrides.clear();
            self.local_slots = Vec::new();
            self.local_count = 0;
        }
    }
    #[inline]
    pub(super) fn get(&self, block: &usize) -> Option<&ExecutableOwnerId> {
        let block = *block;
        if block < self.base_len {
            if let Some(owner) = self.base.as_deref()?.get(block).and_then(Option::as_ref) {
                return Some(owner);
            }
            for (b, owner) in &self.base_overrides {
                if *b == block {
                    return Some(owner);
                }
            }
            None
        } else {
            let cap = self.local_slots.len();
            if cap == 0 {
                return None;
            }
            let mask = cap - 1;
            let shift = usize::BITS - cap.trailing_zeros();
            let mut idx = block_hash_slot(block, shift);
            loop {
                match &self.local_slots[idx] {
                    Some((k, owner)) if *k == block => return Some(owner),
                    None => return None,
                    Some(_) => idx = (idx + 1) & mask,
                }
            }
        }
    }
    fn rehash_local(&mut self, new_cap: usize) {
        if new_cap == 0 {
            self.local_slots = Vec::new();
            self.local_count = 0;
            return;
        }
        let cap = new_cap.next_power_of_two().max(16);
        let old = std::mem::replace(&mut self.local_slots, vec![None; cap]);
        self.local_count = 0;
        let mask = cap - 1;
        let shift = usize::BITS - cap.trailing_zeros();
        for (block, owner) in old.into_iter().flatten() {
            let mut idx = block_hash_slot(block, shift);
            loop {
                if self.local_slots[idx].is_none() {
                    self.local_slots[idx] = Some((block, owner));
                    self.local_count += 1;
                    break;
                }
                idx = (idx + 1) & mask;
            }
        }
    }
    fn insert_local(&mut self, block: usize, owner: ExecutableOwnerId) {
        if (self.local_count + 1).saturating_mul(2) > self.local_slots.len() {
            let new_cap = self.local_slots.len().saturating_mul(2).max(16);
            self.rehash_local(new_cap);
        }
        let cap = self.local_slots.len();
        let mask = cap - 1;
        let shift = usize::BITS - cap.trailing_zeros();
        let mut idx = block_hash_slot(block, shift);
        loop {
            match &mut self.local_slots[idx] {
                Some((k, existing)) if *k == block => {
                    *existing = owner;
                    return;
                }
                None => {
                    self.local_slots[idx] = Some((block, owner));
                    self.local_count += 1;
                    return;
                }
                Some(_) => idx = (idx + 1) & mask,
            }
        }
    }
    fn unfreeze_base(&mut self) {
        let base = self.base.take();
        let overrides = std::mem::take(&mut self.base_overrides);
        let total_needed = self.base_count + overrides.len() + self.local_count;
        self.base_len = 0;
        self.base_count = 0;
        if total_needed.saturating_mul(2) > self.local_slots.len() {
            self.rehash_local(total_needed.saturating_mul(2).max(16));
        }
        if let Some(base) = base {
            for (block, slot) in base.iter().enumerate() {
                if let Some(owner) = *slot {
                    self.insert_local(block, owner);
                }
            }
        }
        for (block, owner) in overrides {
            self.insert_local(block, owner);
        }
    }
    #[inline]
    pub(super) fn insert(&mut self, block: usize, owner: ExecutableOwnerId) {
        if block < self.base_len {
            match self
                .base
                .as_deref()
                .and_then(|b| b.get(block))
                .copied()
                .flatten()
            {
                None => {
                    for (b, existing) in &mut self.base_overrides {
                        if *b == block {
                            *existing = owner;
                            return;
                        }
                    }
                    self.base_overrides.push((block, owner));
                    return;
                }
                Some(existing) if existing == owner => return,
                Some(_) => self.unfreeze_base(),
            }
        }
        self.insert_local(block, owner);
    }
    pub(super) fn compact(&mut self) {
        if self.local_count == 0 {
            if !self.local_slots.is_empty() {
                self.local_slots = Vec::new();
            }
        } else if self.local_slots.len() > 64
            && self.local_count.saturating_mul(4) < self.local_slots.len()
        {
            let target = self
                .local_count
                .saturating_mul(2)
                .next_power_of_two()
                .max(16);
            self.rehash_local(target);
        }
    }
    #[inline]
    pub(super) fn clear(&mut self) {
        self.base = None;
        self.base_len = 0;
        self.base_count = 0;
        self.base_overrides = Vec::new();
        self.local_slots = Vec::new();
        self.local_count = 0;
    }
    #[inline]
    pub(super) fn len(&self) -> usize {
        self.base_count + self.base_overrides.len() + self.local_count
    }
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }
    #[cfg(test)]
    pub(super) fn local_capacity(&self) -> usize {
        self.local_slots.capacity()
    }
    pub(super) fn retain(&mut self, mut f: impl FnMut(&usize, &mut ExecutableOwnerId) -> bool) {
        if let Some(base) = self.base.as_deref() {
            let mut needs_unfreeze = false;
            for (block, slot) in base.iter().enumerate() {
                if let Some(mut copy) = *slot
                    && (!f(&block, &mut copy) || copy != slot.unwrap())
                {
                    needs_unfreeze = true;
                    break;
                }
            }
            if needs_unfreeze {
                self.unfreeze_base();
            }
        }
        if !self.base_overrides.is_empty() {
            self.base_overrides
                .retain_mut(|(block, owner)| f(block, owner));
        }
        if self.local_count > 0 {
            let mut removed = false;
            let mut kept = 0usize;
            for slot in &mut self.local_slots {
                if let Some((block, owner)) = slot {
                    if f(block, owner) {
                        kept += 1;
                    } else {
                        *slot = None;
                        removed = true;
                    }
                }
            }
            if removed {
                if kept == 0 {
                    self.rehash_local(0);
                } else {
                    let target = kept.saturating_mul(2).next_power_of_two().max(16);
                    self.rehash_local(target);
                }
            }
        }
        self.compact();
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = (usize, ExecutableOwnerId)> + '_ {
        let base_slice: &[Option<ExecutableOwnerId>] = self.base.as_deref().unwrap_or(&[]);
        base_slice
            .iter()
            .enumerate()
            .filter_map(|(block, slot)| slot.map(|owner| (block, owner)))
            .chain(self.base_overrides.iter().copied())
            .chain(self.local_slots.iter().flatten().copied())
    }
}

#[derive(Clone)]
enum FastCompiledBlock {
    Int(Box<fast_int::FastIntBlock>),
    StringInterp(Box<fast_int::FastStringInterpBlock>),
}

/// Compact Fibonacci-hashed open-addressed cache of compiled `FastIntBlock` /
/// `FastStringInterpBlock` entries keyed by bytecode block ID. Memory stays `O(live)`
/// regardless of monotonic block IDs.
#[derive(Default)]
struct FastIntCache {
    slots: Vec<Option<(usize, Option<FastCompiledBlock>)>>,
    count: usize,
}

impl FastIntCache {
    #[inline]
    fn is_empty(&self) -> bool {
        self.count == 0
    }
    #[cfg(test)]
    fn capacity(&self) -> usize {
        self.slots.capacity()
    }
    #[inline]
    fn clear(&mut self) {
        self.slots = Vec::new();
        self.count = 0;
    }
    #[inline]
    fn get_or_compile(
        &mut self,
        block_id: usize,
        builtin_end: usize,
        compile: impl FnOnce() -> Option<FastCompiledBlock>,
    ) -> Option<&FastCompiledBlock> {
        if block_id < builtin_end {
            return None;
        }
        let cap = self.slots.len();
        if cap > 0 {
            let mask = cap - 1;
            let shift = usize::BITS - cap.trailing_zeros();
            let mut idx = block_hash_slot(block_id, shift);
            let mut hit = None;
            loop {
                match self.slots[idx] {
                    Some((k, _)) if k == block_id => {
                        hit = Some(idx);
                        break;
                    }
                    None => break,
                    Some(_) => idx = (idx + 1) & mask,
                }
            }
            if let Some(found) = hit {
                return self.slots[found].as_ref().and_then(|(_, v)| v.as_ref());
            }
        }
        self.insert_slow(block_id, compile())
    }
    #[inline]
    fn get_or_compile_int(
        &mut self,
        block_id: usize,
        builtin_end: usize,
        compile: impl FnOnce() -> Option<Box<fast_int::FastIntBlock>>,
    ) -> Option<&fast_int::FastIntBlock> {
        match self.get_or_compile(block_id, builtin_end, || {
            compile().map(FastCompiledBlock::Int)
        }) {
            Some(FastCompiledBlock::Int(fb)) => Some(fb),
            _ => None,
        }
    }
    #[cold]
    fn insert_slow(
        &mut self,
        block_id: usize,
        compiled: Option<FastCompiledBlock>,
    ) -> Option<&FastCompiledBlock> {
        if (self.count + 1).saturating_mul(2) > self.slots.len() {
            let new_cap = self.slots.len().saturating_mul(2).max(16);
            self.rehash(new_cap);
        }
        let cap = self.slots.len();
        let mask = cap - 1;
        let shift = usize::BITS - cap.trailing_zeros();
        let mut idx = block_hash_slot(block_id, shift);
        loop {
            match &mut self.slots[idx] {
                Some((k, existing)) if *k == block_id => {
                    *existing = compiled;
                    break;
                }
                None => {
                    self.slots[idx] = Some((block_id, compiled));
                    self.count += 1;
                    break;
                }
                Some(_) => idx = (idx + 1) & mask,
            }
        }
        self.slots[idx].as_ref().and_then(|(_, v)| v.as_ref())
    }
    fn rehash(&mut self, new_cap: usize) {
        if new_cap == 0 {
            self.slots = Vec::new();
            self.count = 0;
            return;
        }
        let cap = new_cap.next_power_of_two().max(16);
        let old = std::mem::replace(&mut self.slots, vec![None; cap]);
        self.count = 0;
        let mask = cap - 1;
        let shift = usize::BITS - cap.trailing_zeros();
        for (block_id, entry) in old.into_iter().flatten() {
            let mut idx = block_hash_slot(block_id, shift);
            loop {
                if self.slots[idx].is_none() {
                    self.slots[idx] = Some((block_id, entry));
                    self.count += 1;
                    break;
                }
                idx = (idx + 1) & mask;
            }
        }
    }
    fn retain(&mut self, mut keep: impl FnMut(usize) -> bool) {
        if self.count == 0 {
            if !self.slots.is_empty() {
                self.slots = Vec::new();
            }
            return;
        }
        let mut removed = false;
        let mut kept = 0usize;
        for slot in &mut self.slots {
            if let Some((block_id, _)) = slot {
                if keep(*block_id) {
                    kept += 1;
                } else {
                    *slot = None;
                    removed = true;
                }
            }
        }
        if removed {
            if kept == 0 {
                self.rehash(0);
            } else {
                let target = kept.saturating_mul(2).next_power_of_two().max(16);
                self.rehash(target);
            }
        } else if self.slots.len() > 64 && self.count.saturating_mul(4) < self.slots.len() {
            let target = self.count.saturating_mul(2).next_power_of_two().max(16);
            self.rehash(target);
        }
    }
}

/// Static call targets own code state, never captured receivers/environments.
type CustomThisDeclMap = crate::heap::FastMap<
    (usize, ObjectId, Option<type_resolution::CustomThisSite>),
    type_resolution::DeclarationValue,
>;

type ModuleMemberCacheSlot = Option<(usize, usize, ObjectId, bool, Value)>;
type ModuleMemberCache = [ModuleMemberCacheSlot; 4];

pub struct Vm {
    program: Arc<Program>,
    context: EvaluationContext,
    callback_closing: bool,
    log_buffer: Vec<u16>,
    heap: Heap,
    #[allow(clippy::vec_box)]
    frames: Vec<Box<Frame>>,
    #[allow(clippy::vec_box)]
    frame_pool: Vec<Box<Frame>>,
    stack: identity::OperandStack,
    inputs: Vec<Value>,
    state: State,
    suspended: Vec<SuspendedContext>,
    next_request: u64,
    instructions: u64,
    member_evaluations: u64,
    code_validation: Result<(), RuntimeError>,
    power_assertions: bool,
    pure_standard_host: bool,
    inline_module_depth: u8,
    active_type_trackers: usize,
    /// Optional power-assertion trace active during `pkl test` failing-fact re-evaluation.
    fact_tracker: Option<(PklString, Span, typecheck::Trace)>,
    /// Keys belong to this immutable Program; values belong only to this evaluator.
    /// Reentering or restarting a declaration retains its first captured environment.
    public_primary: Option<ObjectId>,
    modules_original: modules::ModuleCache,
    modules_stdlib: Arc<modules::ModuleCache>,
    modules_resolved: modules::ModuleCache,
    resources: BTreeMap<crate::host::resources::CacheKey, Option<Value>>,
    glob_list_threshold: u32,
    class_singletons: Arc<BTreeMap<usize, ObjectId>>,
    class_init_frames: Vec<usize>,
    pending_classes: std::collections::VecDeque<(
        ObjectId,
        Span,
        Option<Arc<crate::value::RuntimeSource>>,
        usize,
    )>,
    builtin_classes: Arc<BTreeMap<classes::BuiltinClass, ObjectId>>,
    builtin_fast_classes: FastBuiltinClasses,
    alias_singletons: Arc<BTreeMap<usize, ObjectId>>,
    /// Weak handles: live empty strict values share Java's EMPTY identity, but
    /// this lookup does not keep discarded values or producer scopes alive.
    empty_collections: [Option<ObjectId>; 3],
    empty_objects: [Option<ObjectId>; 3],
    resolved_declarations:
        Arc<crate::heap::FastMap<(usize, ObjectId), type_resolution::DeclarationValue>>,
    /// Site-scoped `this` type resolutions for `custom_this` constraints (`Any(this is this)`),
    /// keyed by `(recipe, owner, site)` so distinct `typealias` use sites do not share a
    /// closed `DeclarationValue::Value` while repeated checks at the same use site do.
    custom_this_declarations: CustomThisDeclMap,
    resolved_instruction_types: crate::heap::FastMap<(usize, usize, ObjectId, bool), TypeCheck>,
    resolved_property_types: crate::heap::FastMap<(usize, ObjectId), TypeCheck>,
    type_parent_defaults: Arc<crate::heap::FastMap<(usize, usize), Value>>,
    /// Verified nominal types for immutable strict List/Set/Map values (`len >= 4`).
    verified_strict_collections: crate::heap::FastMap<(ObjectId, FastStrictTypeKey), ()>,
    /// Static call targets own code state, never captured receivers/environments.
    executable_roots: ExecutableRoots,
    code_arenas: Vec<query_lifecycle::CodeArena>,
    declaration_roots_dirty: bool,
    declaration_roots_lens: (usize, usize, usize, usize, usize, usize),
    unowned_declaration_roots: Arc<Vec<Value>>,
    public_operation_entries: BTreeSet<usize>,
    query_cache: Vec<CachedQuery>,
    auto_gc: bool,
    gc_threshold: usize,
    last_gc_arenas: usize,
    gc_epoch: u64,
    session_root: Option<Value>,
    pub(crate) schema_roots: Vec<Value>,
    uncached_module_uris: std::collections::VecDeque<(PklString, PklString)>,
    cached_module_uris: BTreeSet<PklString>,
    /// 1-entry MRU cache for warm persistent public operations (bypasses BTreeMap URI compares).
    last_warm_module: Option<(PklString, ObjectId)>,
    fast_int_cache: FastIntCache,
    /// Per-block summary cache for `rendering::is_pure_shallow_member_block`.
    /// 0 = impure, `1 | (mask << 1)` = pure requiring scalar locals at set bit depths.
    pure_shallow_blocks: crate::heap::FastMap<usize, u64>,
    fast_int_captured: Vec<i64>,
    fast_int_vals: Vec<i64>,
    fast_int_locals: Vec<i64>,
    fast_int_calls: Vec<(u32, u32)>,
    scratch_utf8: String,
    profiling_enabled: bool,
    pub(crate) platform_metadata: Option<crate::logging::PlatformMetadata>,
    pub(crate) monotonic_clock: Option<crate::logging::MonotonicClock>,
}

impl Vm {
    pub fn new(program: Arc<Program>) -> Self {
        Self::with_context(program, EvaluationContext::default())
    }

    pub fn with_context(mut program: Arc<Program>, context: EvaluationContext) -> Self {
        let registration = if let Some(source) = &context.primary_source {
            if program
                .units
                .get(0)
                .is_some_and(|unit| unit.identity.is_none())
            {
                Arc::make_mut(&mut program).register_primary_source(
                    source.clone(),
                    crate::modules::ModuleIdentity {
                        original_uri: source.uri.clone(),
                        resolved_uri: source.uri.clone(),
                    },
                )
            } else {
                Ok(())
            }
        } else {
            Ok(())
        };
        // Compiled caches cannot retain evaluator-owned handles. Validate once,
        // independently of repeated evaluation state creation. Builtin blocks
        // emitted by Program::new contain no heap object constants.
        let code_validation = if program
            .blocks
            .iter_with_ids()
            .filter(|(id, _)| !program.builtin_block_range.contains(id))
            .flat_map(|(_, block)| block.iter())
            .any(|instruction| matches!(instruction, Instruction::Constant(value) if value.heap_id().is_some()))
        {
            Err(invalid(
                "object constants cannot be stored in compiled code",
            ))
        } else {
            Ok(())
        };
        let platform_metadata = context.platform_metadata.clone();
        Self {
            program,
            context,
            callback_closing: false,
            log_buffer: Vec::new(),
            heap: Heap::new(),
            frames: Vec::new(),
            frame_pool: Vec::new(),
            stack: identity::OperandStack::default(),
            inputs: Vec::new(),
            state: State::Idle,
            suspended: Vec::new(),
            next_request: 1,
            instructions: 0,
            member_evaluations: 0,
            code_validation: registration.and(code_validation),
            power_assertions: false,
            pure_standard_host: false,
            inline_module_depth: 0,
            active_type_trackers: 0,
            fact_tracker: None,
            public_primary: None,
            modules_original: modules::ModuleCache::default(),
            modules_stdlib: empty_module_cache_arc(),
            modules_resolved: modules::ModuleCache::default(),
            resources: BTreeMap::new(),
            glob_list_threshold: 16384,
            class_singletons: empty_singleton_map_arc(),
            class_init_frames: Vec::new(),
            pending_classes: std::collections::VecDeque::new(),
            builtin_classes: empty_builtin_classes_arc(),
            builtin_fast_classes: FastBuiltinClasses::default(),
            alias_singletons: empty_singleton_map_arc(),
            empty_collections: [None; 3],
            empty_objects: [None; 3],
            resolved_declarations: empty_resolved_decls_arc(),
            custom_this_declarations: crate::heap::FastMap::default(),
            resolved_instruction_types: crate::heap::FastMap::default(),
            resolved_property_types: crate::heap::FastMap::default(),
            type_parent_defaults: empty_type_parent_defaults_arc(),
            verified_strict_collections: crate::heap::FastMap::default(),
            executable_roots: ExecutableRoots::new(),
            code_arenas: Vec::new(),
            declaration_roots_dirty: true,
            declaration_roots_lens: (0, 0, 0, 0, 0, 0),
            unowned_declaration_roots: empty_value_vec_arc(),
            public_operation_entries: BTreeSet::new(),
            query_cache: Vec::new(),
            auto_gc: false,
            gc_threshold: MIN_GC_THRESHOLD,
            last_gc_arenas: 0,
            gc_epoch: 1,
            session_root: None,
            schema_roots: Vec::new(),
            uncached_module_uris: std::collections::VecDeque::new(),
            cached_module_uris: BTreeSet::new(),
            last_warm_module: None,
            fast_int_cache: FastIntCache::default(),
            pure_shallow_blocks: crate::heap::FastMap::default(),
            fast_int_captured: Vec::new(),
            fast_int_vals: Vec::new(),
            fast_int_locals: Vec::new(),
            fast_int_calls: Vec::new(),
            scratch_utf8: String::with_capacity(256),
            profiling_enabled: false,
            platform_metadata,
            monotonic_clock: None,
        }
    }

    pub fn set_profiling_enabled(&mut self, enabled: bool) {
        self.profiling_enabled = enabled;
    }

    /// Captures the current Pkl VM call stack (leaf-first) for CPU profiling (`#1823`).
    pub fn sample_stack_frames(&self) -> Vec<crate::profiler::ProfileFrame> {
        let mut out = Vec::with_capacity(self.frames.len());
        for frame in self.frames.iter().rev() {
            let Some(meta) = self.program.metadata.get(frame.block) else {
                continue;
            };
            let name_raw = meta.member.to_java_utf8();
            if name_raw.is_empty() && meta.source.is_none() {
                continue;
            }
            let name = if name_raw.is_empty() {
                "<anonymous>".to_string()
            } else {
                name_raw
            };
            let (filename, line) = if let Some(ref source) = meta.source {
                let uri = source.uri.to_java_utf8();
                let filename = if uri
                    .as_bytes()
                    .get(..5)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"file:"))
                {
                    let raw = uri[5..].strip_prefix("//").unwrap_or(&uri[5..]);
                    let path_part = raw.split(['?', '#']).next().unwrap_or(raw);
                    Some(crate::packages::zip::percent_decode(path_part))
                } else {
                    None
                };
                let pc = frame.pc.saturating_sub(1);
                let span = meta
                    .spans
                    .get(pc)
                    .copied()
                    .flatten()
                    .or(meta.member_span)
                    .or(meta.declaration);
                let line = span
                    .and_then(|s| source.text.index().position(s.start))
                    .map_or(0, |pos| pos.line as i64);
                (filename, line)
            } else {
                (None, 0)
            };
            out.push(crate::profiler::ProfileFrame {
                name,
                filename,
                line,
            });
        }
        out
    }

    pub fn set_platform_metadata(&mut self, metadata: Option<crate::logging::PlatformMetadata>) {
        self.platform_metadata = metadata;
    }

    pub fn set_monotonic_clock(&mut self, clock: crate::logging::MonotonicClock) {
        self.monotonic_clock = Some(clock);
    }

    pub fn set_power_assertions(&mut self, enabled: bool) {
        self.power_assertions = enabled;
    }

    pub(crate) fn set_pure_standard_host(&mut self, enabled: bool) {
        self.pure_standard_host = enabled;
    }

    #[inline]
    pub(crate) fn public_primary_id(&self) -> Option<ObjectId> {
        self.public_primary
    }

    fn available(&self) -> Result<(), RuntimeError> {
        match self.state {
            State::Closed => Err(RuntimeError::new(ErrorKind::Closed, "evaluator is closed")),
            State::Running | State::Waiting(_) => Err(RuntimeError::new(
                ErrorKind::Busy,
                "evaluation is already active",
            )),
            _ => Ok(()),
        }
    }

    pub fn start(&mut self, entry: usize, inputs: Vec<Value>) -> Result<(), RuntimeError> {
        self.start_entry(entry, inputs, true)
    }

    /// Continue an already admitted evaluation after its preceding entry finished.
    /// This is not a new evaluator invocation, so its buffered logs survive.
    pub(crate) fn continue_entry(
        &mut self,
        entry: usize,
        inputs: Vec<Value>,
    ) -> Result<(), RuntimeError> {
        if !matches!(self.state, State::Finished(_)) {
            return Err(invalid("continuation requires a completed entry"));
        }
        let result = self.start_entry(entry, inputs, false);
        if let Err(error) = &result {
            self.state = State::Finished(Err(error.clone()));
        }
        result
    }

    #[inline]
    fn alloc_frame(
        &mut self,
        block: usize,
        pc: usize,
        base: usize,
        environment: Environment,
    ) -> Box<Frame> {
        if let Some(mut frame) = self.frame_pool.pop() {
            frame.block = block;
            frame.pc = pc;
            frame.base = base;
            frame.environment = environment;
            frame
        } else {
            Frame::new_empty(block, pc, base, environment)
        }
    }

    #[inline]
    fn recycle_frame(&mut self, mut frame: Box<Frame>) {
        if self.frame_pool.len() < 64 {
            frame.reset_for_pool();
            self.frame_pool.push(frame);
        }
    }

    fn start_entry(
        &mut self,
        entry: usize,
        inputs: Vec<Value>,
        clear_logs: bool,
    ) -> Result<(), RuntimeError> {
        self.available()?;
        self.code_validation.clone()?;
        if self.program.blocks.get(entry).is_none() {
            return Err(invalid("invalid entry block"));
        }
        for input in &inputs {
            self.heap.validate_value(input)?;
        }
        let mut environment = Environment::default();
        if let Some(index) = self
            .program
            .metadata
            .get(entry)
            .and_then(|m| m.module_receiver_input)
        {
            let receiver = inputs
                .get(index)
                .ok_or_else(|| invalid("missing module input"))?
                .as_object()?;
            environment.scopes.push(Scope {
                receiver,
                owner: receiver,
            });
        }
        if clear_logs {
            self.log_buffer.clear();
        }
        self.stack.clear();
        self.inputs = inputs;
        let frame = self.alloc_frame(entry, 0, 0, environment);
        self.frames.push(frame);
        self.state = State::Running;
        Ok(())
    }

    #[inline]
    pub(crate) fn has_warm_cached_module(&self, uri: &PklString) -> bool {
        if self.code_validation.is_err() || self.available().is_err() {
            return false;
        }
        if let Some((last_uri, _)) = &self.last_warm_module
            && last_uri == uri
        {
            return true;
        }
        self.cached_module_uris.contains(uri) && self.modules_original.get_ref(uri).is_some()
    }

    pub(crate) fn try_start_warm_cached_public_op_str(
        &mut self,
        uri: &str,
        op: WarmPublicOp<'_>,
    ) -> Result<bool, RuntimeError> {
        self.available()?;
        if let Err(err) = &self.code_validation {
            return Err(err.clone());
        }
        if let Some((last_uri, receiver)) = &self.last_warm_module
            && last_uri.as_str() == Some(uri)
        {
            let receiver = *receiver;
            return self.start_warm_cached_receiver(receiver, op);
        }
        if self.cached_module_uris.is_empty() {
            return Ok(false);
        }
        let uri_pkl = PklString::from(uri);
        self.try_start_warm_cached_public_op(&uri_pkl, op)
    }

    pub(crate) fn try_start_warm_cached_public_op(
        &mut self,
        uri: &PklString,
        op: WarmPublicOp<'_>,
    ) -> Result<bool, RuntimeError> {
        self.available()?;
        if let Err(err) = &self.code_validation {
            return Err(err.clone());
        }
        let receiver = if let Some((last_uri, receiver)) = &self.last_warm_module
            && last_uri == uri
        {
            *receiver
        } else {
            if !self.cached_module_uris.contains(uri) {
                return Ok(false);
            }
            let Some(cached) = self.modules_original.get_ref(uri) else {
                return Ok(false);
            };
            match cached {
                modules::CachedModule::Failed(error) => {
                    let error = error.clone();
                    self.start_failed(error)?;
                    return Ok(true);
                }
                modules::CachedModule::Value(receiver) => {
                    let receiver = *receiver;
                    self.last_warm_module = Some((uri.clone(), receiver));
                    receiver
                }
            }
        };
        self.start_warm_cached_receiver(receiver, op)
    }

    fn start_warm_cached_receiver(
        &mut self,
        receiver: ObjectId,
        op: WarmPublicOp<'_>,
    ) -> Result<bool, RuntimeError> {
        match op {
            WarmPublicOp::OutputText
            | WarmPublicOp::OutputBytes
            | WarmPublicOp::LoadModule
            | WarmPublicOp::PklBinaryModule
            | WarmPublicOp::PklBinaryOutputText
            | WarmPublicOp::PklBinaryOutputValue
            | WarmPublicOp::PklBinaryOutputBytes => {
                let slot = match op {
                    WarmPublicOp::OutputText => 0,
                    WarmPublicOp::OutputBytes => 1,
                    WarmPublicOp::LoadModule => 2,
                    WarmPublicOp::PklBinaryModule => 3,
                    WarmPublicOp::PklBinaryOutputText => 4,
                    WarmPublicOp::PklBinaryOutputValue => 5,
                    WarmPublicOp::PklBinaryOutputBytes => 6,
                    WarmPublicOp::Query { .. } => unreachable!(),
                };
                let entry = self.program.public_warm_blocks[slot];
                self.public_primary = Some(receiver);
                self.start_entry(entry, vec![Value::Object(receiver)], true)?;
                Ok(true)
            }
            WarmPublicOp::Query {
                expression,
                raw_value,
                encode_pkl_binary,
            } => {
                let Some(unit) = self.heap.get(receiver)?.module_unit else {
                    return Ok(false);
                };
                let power_assertions = self.power_assertions;
                let Some((owner, entry)) = self.query_cache.iter().find_map(|cached| {
                    (cached.unit == unit
                        && cached.raw_value == raw_value
                        && cached.power_assertions == power_assertions
                        && cached.expression.as_str() == Some(expression)
                        && self.heap.executable_is_live(cached.owner))
                    .then_some((cached.owner, cached.entry))
                }) else {
                    return Ok(false);
                };
                self.public_primary = Some(receiver);
                self.log_buffer.clear();
                self.stack.clear();
                self.inputs.clear();
                if encode_pkl_binary {
                    let encode_block = self.program.public_warm_blocks[7];
                    let wrapper = self.alloc_frame(encode_block, 0, 0, Environment::default());
                    self.frames.push(wrapper);
                }
                let mut frame = if let Some(mut pooled) = self.frame_pool.pop() {
                    pooled.block = entry;
                    pooled.pc = 0;
                    pooled.base = 0;
                    pooled
                } else {
                    Frame::new_empty(entry, 0, 0, Environment::default())
                };
                frame.environment.executable_owner = Some(owner);
                frame.environment.code_owner = Some(owner);
                frame.environment.scopes = crate::heap::ScopeList::from_single(Scope {
                    receiver,
                    owner: receiver,
                });
                self.frames.push(frame);
                self.state = State::Running;
                Ok(true)
            }
        }
    }

    pub(crate) fn start_failed(&mut self, error: RuntimeError) -> Result<(), RuntimeError> {
        self.available()?;
        self.public_primary = None;
        self.log_buffer.clear();
        self.stack.clear();
        self.inputs.clear();
        self.frames.clear();
        self.finish_error(error);
        Ok(())
    }

    /// Enter a callback evaluation while the current context waits for Host I/O.
    /// The program, heap and successful member cache belong to the evaluator.
    pub(crate) fn validate_pending_request(&self, id: u64) -> Result<(), RuntimeError> {
        if matches!(&self.state, State::Waiting(request) if request.id() == id) {
            Ok(())
        } else {
            Err(RuntimeError::new(
                ErrorKind::Host,
                "stale or unexpected Host completion",
            ))
        }
    }
    pub(crate) fn reenter(
        &mut self,
        request: u64,
        entry: usize,
        inputs: Vec<Value>,
    ) -> Result<(), RuntimeError> {
        if !matches!(&self.state, State::Waiting(pending) if pending.id() == request) {
            return Err(RuntimeError::new(
                ErrorKind::Host,
                "stale or unexpected Host completion",
            ));
        }
        if self.suspended.len() >= 63 {
            return Err(RuntimeError::new(
                ErrorKind::Busy,
                "experiment context limit exceeded",
            ));
        }
        let diagnostic_callers = self
            .frames
            .iter()
            .enumerate()
            .rev()
            .skip(1)
            .filter_map(|(index, frame)| {
                if frame.hides_callsite()
                    || self
                        .frames
                        .get(index + 1)
                        .is_some_and(|child| self.object_method_signature_frame(child))
                {
                    return None;
                }
                let metadata = self.program.metadata.get(frame.block)?;
                let span = (*metadata.spans.get(frame.pc.saturating_sub(1))?)?;
                Some(RuntimeFrame {
                    anonymous: false,
                    source: metadata.source.clone(),
                    span,
                    member: frame
                        .diagnostic_member
                        .clone()
                        .unwrap_or_else(|| metadata.member.clone()),
                })
            })
            .collect();
        self.suspended.push(SuspendedContext {
            public_primary: self.public_primary.take(),
            diagnostic_callers,
            frames: std::mem::take(&mut self.frames),
            stack: std::mem::take(&mut self.stack),
            inputs: std::mem::take(&mut self.inputs),
            state: std::mem::replace(&mut self.state, State::Idle),
        });
        if let Err(error) = self.start(entry, inputs) {
            self.restore_context();
            return Err(error);
        }
        self.recompute_active_type_trackers();
        Ok(())
    }

    /// Called only after the Host has captured the completed nested result.
    pub(crate) fn finish_reentry(&mut self) {
        if matches!(self.state, State::Finished(_)) {
            self.restore_context();
        }
    }

    fn recompute_active_type_trackers(&mut self) {
        self.active_type_trackers = self
            .frames
            .iter()
            .filter(|frame| frame.type_run.as_deref().is_some_and(TypeRun::has_tracker))
            .count()
            + usize::from(self.fact_tracker.is_some());
    }

    pub(crate) fn begin_fact_trace(
        &mut self,
        module_uri: &PklString,
        group_name: &PklString,
        fact_span: Span,
    ) -> bool {
        if !self.power_assertions {
            return false;
        }
        let Some(modules::CachedModule::Value(mod_id)) = self
            .modules_original
            .get_ref(module_uri)
            .or_else(|| self.modules_resolved.get_ref(module_uri))
            .cloned()
        else {
            return false;
        };
        let facts_key = CacheKey {
            entry: false,
            owner: None,
            name: "facts".into(),
            method: false,
        };
        let Ok(mod_obj) = self.heap.get(mod_id) else {
            return false;
        };
        let Some(Value::Object(facts_id)) = mod_obj.cache_get_completed(&facts_key) else {
            return false;
        };
        let facts_id = *facts_id;
        let Ok(members) = collections::ordered_members(&self.heap, facts_id) else {
            return false;
        };
        let group_val = Value::String(group_name.clone());
        let Some(entry_name) = members
            .into_iter()
            .find(|m| m.key == group_val)
            .map(|m| m.name)
        else {
            return false;
        };
        let entry_key = CacheKey {
            entry: true,
            owner: None,
            name: entry_name,
            method: false,
        };
        let Ok(facts_obj) = self.heap.get(facts_id) else {
            return false;
        };
        let Some(Value::Object(listing_id)) = facts_obj.cache_get_completed(&entry_key) else {
            return false;
        };
        let listing_id = *listing_id;
        let Ok(object) = self.heap.get_mut(listing_id) else {
            return false;
        };
        object.cache_clear();
        object.list_elements = None;
        self.fact_tracker = Some((module_uri.clone(), fact_span, BTreeMap::new()));
        self.recompute_active_type_trackers();
        true
    }

    pub(crate) fn finish_fact_trace(&mut self) -> Vec<crate::diagnostic::PowerAssertionValue> {
        let Some((_, _, trace)) = self.fact_tracker.take() else {
            return Vec::new();
        };
        self.recompute_active_type_trackers();
        let mut out = Vec::with_capacity(trace.len());
        for (span, obs) in trace {
            if let Ok(value) = obs.value.render(&self.heap, &self.program.module_name) {
                out.push(crate::diagnostic::PowerAssertionValue {
                    span,
                    value,
                    executions: obs.executions,
                    hidden: matches!(
                        obs.value,
                        typecheck::ObservedValue::Runtime(Value::Function(_))
                    ),
                });
            }
        }
        out
    }

    fn restore_context(&mut self) {
        if let Some(context) = self.suspended.pop() {
            self.public_primary = context.public_primary;
            self.frames = context.frames;
            self.stack = context.stack;
            self.inputs = context.inputs;
            self.state = context.state;
            self.recompute_active_type_trackers();
        }
    }

    #[inline]
    pub(crate) fn has_pending_requests(&self) -> bool {
        matches!(self.state, State::Waiting(_))
            || self
                .suspended
                .iter()
                .any(|context| matches!(context.state, State::Waiting(_)))
    }

    pub(crate) fn pending_requests(&self) -> Vec<Option<PendingRequest>> {
        self.suspended
            .iter()
            .map(|context| &context.state)
            .chain(std::iter::once(&self.state))
            .map(|state| match state {
                State::Waiting(request) => Some(request.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn start_member(
        &mut self,
        receiver: ObjectId,
        name: impl Into<PklString>,
    ) -> Result<(), RuntimeError> {
        let name = name.into();
        self.available()?;
        self.heap.get(receiver)?;
        self.log_buffer.clear();
        self.inputs.clear();
        self.stack.clear();
        self.state = State::Running;
        if matches!(
            self.heap.get(receiver)?.collection_kind,
            crate::heap::CollectionKind::Map | crate::heap::CollectionKind::Set
        ) && self.collection_builtin(receiver, &name)?
        {
            self.finish_top()?;
            return Ok(());
        }
        if let Err(error) = self.force(receiver, receiver, name, false, true, false) {
            self.fail(error);
        } else if self.frames.is_empty() {
            self.finish_top()?;
        }
        Ok(())
    }

    pub fn poll(&mut self, budget: usize) -> VmPoll {
        let mut remaining = budget;
        while remaining > 0 {
            match &self.state {
                State::Waiting(request) => return request.poll(),
                State::Finished(result) => return VmPoll::Ready(result.clone()),
                State::Closed => {
                    return VmPoll::Ready(Err(RuntimeError::new(
                        ErrorKind::Closed,
                        "evaluator is closed",
                    )));
                }
                State::Idle => {
                    return VmPoll::Ready(Err(invalid("evaluation has not been started")));
                }
                State::Running => {}
            }
            if self.auto_gc && self.heap.allocations_since_gc() >= self.gc_threshold {
                let stats = self.collect(&[]);
                self.gc_threshold = stats.live.saturating_mul(2).max(MIN_GC_THRESHOLD);
                self.last_gc_arenas = self.code_arenas.len();
            }
            let fast = self.poll_fast_run(remaining);
            remaining = remaining.saturating_sub(fast);
            if remaining == 0 || !matches!(self.state, State::Running) {
                continue;
            }
            if fast > 0 && self.auto_gc && self.heap.allocations_since_gc() >= self.gc_threshold {
                let stats = self.collect(&[]);
                self.gc_threshold = stats.live.saturating_mul(2).max(MIN_GC_THRESHOLD);
                self.last_gc_arenas = self.code_arenas.len();
            }
            self.instructions += 1;
            remaining -= 1;
            if let Err(error) = self.step() {
                self.fail(error);
            }
        }
        match &self.state {
            State::Waiting(request) => request.poll(),
            State::Finished(result) => VmPoll::Ready(result.clone()),
            State::Closed => VmPoll::Ready(Err(RuntimeError::new(
                ErrorKind::Closed,
                "evaluator is closed",
            ))),
            _ => VmPoll::Yielded,
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn poll_fast_load_and_stack(
        instruction: &Instruction,
        base: usize,
        frames: &mut [Box<Frame>],
        stack: &mut identity::OperandStack,
    ) -> bool {
        match instruction {
            Instruction::LoadLocal(depth) => {
                let locals = &frames.last().unwrap().environment.locals;
                let Some(offset) = depth.checked_add(1) else {
                    return false;
                };
                let Some(index) = locals.len().checked_sub(offset) else {
                    return false;
                };
                match &locals[index] {
                    Value::Int(n) => stack.push_raw(Value::Int(n.boxed())),
                    Value::Bool(b) => stack.push_raw(Value::Bool(*b)),
                    Value::Float(f) => stack.push_raw(Value::Float(f.boxed())),
                    Value::Null => stack.push_raw(Value::Null),
                    other => stack.push_raw(other.clone()),
                }
                true
            }
            Instruction::StoreLocal(depth) => {
                if stack.len() <= base {
                    return false;
                }
                let locals = &mut frames.last_mut().unwrap().environment.locals;
                let Some(offset) = depth.checked_add(1) else {
                    return false;
                };
                let Some(index) = locals.len().checked_sub(offset) else {
                    return false;
                };
                locals[index] = stack.pop().unwrap();
                true
            }
            Instruction::Constant(value) => {
                match value {
                    Value::Int(n) => stack.push_raw(Value::Int(n.boxed())),
                    Value::Bool(b) => stack.push_raw(Value::Bool(*b)),
                    Value::Float(f) => stack.push_raw(Value::Float(f.boxed())),
                    Value::Null => stack.push_raw(Value::Null),
                    other => stack.push_raw(other.clone()),
                }
                true
            }
            Instruction::Pop => {
                if stack.len() <= base {
                    return false;
                }
                stack.pop();
                true
            }
            Instruction::Duplicate => {
                if stack.len() <= base {
                    return false;
                }
                let value = stack.last().unwrap().clone();
                stack.push_raw(value);
                true
            }
            Instruction::Swap => {
                if stack.len() < base + 2 {
                    return false;
                }
                let len = stack.len();
                stack.swap(len - 1, len - 2);
                true
            }
            Instruction::Not => {
                if stack.len() <= base {
                    return false;
                }
                if let Some(Value::Bool(b)) = stack.last_mut() {
                    *b = !*b;
                    true
                } else {
                    false
                }
            }
            Instruction::CheckLogicalLeft { .. }
            | Instruction::CheckLogicalRight { .. }
            | Instruction::CheckBoolean => {
                stack.len() > base && matches!(stack.last(), Some(Value::Bool(_)))
            }
            Instruction::NonNull => {
                stack.len() > base && stack.last().is_some_and(|v| !v.is_null())
            }
            Instruction::StripNullDefault => {
                if stack.len() <= base {
                    return false;
                }
                if let Some(top_val) = stack.last_mut()
                    && top_val.is_null()
                {
                    *top_val = Value::Null;
                }
                true
            }
            Instruction::PopLocal => {
                let env = &mut frames.last_mut().unwrap().environment;
                let Some(idx) = env.locals.len().checked_sub(1) else {
                    return false;
                };
                env.copy_locals.remove(&idx);
                env.local_owners.remove(&idx);
                env.locals.pop();
                true
            }
            Instruction::LoadThis => {
                let frame = frames.last().unwrap();
                if let Some(receiver) = &frame.environment.this_value {
                    stack.push_raw(receiver.clone());
                    true
                } else if let Some(scope) = frame.environment.scopes.first() {
                    stack.push_raw(Value::Object(scope.receiver));
                    true
                } else {
                    false
                }
            }
            Instruction::LoadOuter => {
                let frame = frames.last().unwrap();
                if let Some(value) = &frame.environment.outer_value {
                    stack.push_raw(value.clone());
                    true
                } else if let Some(scope) = frame.environment.scopes.get(usize::from(!frame.lambda))
                {
                    stack.push_raw(Value::Object(scope.receiver));
                    true
                } else {
                    false
                }
            }
            Instruction::LoadModule => {
                let frame = frames.last().unwrap();
                if let Some(scope) = frame.environment.scopes.last() {
                    stack.push_raw(Value::Object(scope.receiver));
                    true
                } else {
                    false
                }
            }
            Instruction::CheckInterpolate => {
                stack.len() > base && matches!(stack.last(), Some(Value::String(_) | Value::Int(_)))
            }
            _ => false,
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn poll_fast_arith_and_cmp(
        instruction: &Instruction,
        base: usize,
        frames: &[Box<Frame>],
        stack: &mut identity::OperandStack,
        scratch_utf8: &mut String,
    ) -> bool {
        match instruction {
            Instruction::AddIntConstant(right) => {
                if stack.len() <= base {
                    return false;
                }
                if let Some(Value::Int(left)) = stack.last_mut() {
                    let Some(sum) = left.get().checked_add(*right) else {
                        return false;
                    };
                    *left = crate::value_identity::Number::from(sum).boxed();
                    true
                } else {
                    false
                }
            }
            Instruction::Add => {
                if stack.len() < base + 2 || frames.last().unwrap().collection_addition.is_some() {
                    return false;
                }
                let len = stack.len();
                match (&stack[len - 2], &stack[len - 1]) {
                    (Value::Int(l), Value::Int(r)) => {
                        let Some(sum) = l.get().checked_add(r.get()) else {
                            return false;
                        };
                        let Some(Value::Int(_)) = stack.pop() else {
                            unreachable!()
                        };
                        if let Some(Value::Int(slot)) = stack.last_mut() {
                            *slot = crate::value_identity::Number::from(sum).boxed();
                        }
                        true
                    }
                    (Value::String(l), Value::String(r)) => {
                        if l.len_bytes().saturating_add(r.len_bytes()) > MAX_STRING_CONCAT_BYTES {
                            return false;
                        }
                        let Some(Value::String(r)) = stack.pop() else {
                            unreachable!()
                        };
                        let Some(Value::String(l)) = stack.pop() else {
                            unreachable!()
                        };
                        stack.push_raw(Value::string(l.concat(&r)));
                        true
                    }
                    _ => false,
                }
            }
            Instruction::Subtract => {
                if stack.len() < base + 2 {
                    return false;
                }
                let len = stack.len();
                if let (Value::Int(l), Value::Int(r)) = (&stack[len - 2], &stack[len - 1]) {
                    let Some(diff) = l.get().checked_sub(r.get()) else {
                        return false;
                    };
                    let Some(Value::Int(_)) = stack.pop() else {
                        unreachable!()
                    };
                    if let Some(Value::Int(slot)) = stack.last_mut() {
                        *slot = crate::value_identity::Number::from(diff).boxed();
                    }
                    true
                } else {
                    false
                }
            }
            Instruction::Multiply => {
                if stack.len() < base + 2 {
                    return false;
                }
                let len = stack.len();
                if let (Value::Int(l), Value::Int(r)) = (&stack[len - 2], &stack[len - 1]) {
                    let Some(prod) = l.get().checked_mul(r.get()) else {
                        return false;
                    };
                    let Some(Value::Int(_)) = stack.pop() else {
                        unreachable!()
                    };
                    if let Some(Value::Int(slot)) = stack.last_mut() {
                        *slot = crate::value_identity::Number::from(prod).boxed();
                    }
                    true
                } else {
                    false
                }
            }
            Instruction::Less
            | Instruction::LessEqual
            | Instruction::Greater
            | Instruction::GreaterEqual => {
                if stack.len() < base + 2 {
                    return false;
                }
                let len = stack.len();
                if let (Value::Int(l), Value::Int(r)) = (&stack[len - 2], &stack[len - 1]) {
                    let (lv, rv) = (l.get(), r.get());
                    let res = match instruction {
                        Instruction::Less => lv < rv,
                        Instruction::LessEqual => lv <= rv,
                        Instruction::Greater => lv > rv,
                        Instruction::GreaterEqual => lv >= rv,
                        _ => unreachable!(),
                    };
                    let Some(Value::Int(_)) = stack.pop() else {
                        unreachable!()
                    };
                    let Some(Value::Int(_)) = stack.pop() else {
                        unreachable!()
                    };
                    stack.push_raw(Value::Bool(res));
                    true
                } else {
                    false
                }
            }
            Instruction::FinishInterpolation(count) => {
                stack.len() >= base + *count
                    && finish_interpolation_on_stack(stack, *count, scratch_utf8).is_ok()
            }
            Instruction::ToString => {
                if stack.len() <= base {
                    return false;
                }
                match stack.last() {
                    Some(Value::Int(n)) => {
                        let s = format_i64_pkl_string(n.get());
                        let Some(Value::Int(_)) = stack.pop() else {
                            unreachable!()
                        };
                        stack.push_raw(Value::String(s));
                        true
                    }
                    Some(Value::String(_)) => true,
                    _ => false,
                }
            }
            _ => false,
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    #[allow(clippy::too_many_arguments)]
    fn poll_fast_collection_step(
        instruction: &Instruction,
        code_len: usize,
        base: usize,
        active_type_trackers: usize,
        profiling_enabled: bool,
        max_steps: usize,
        frames: &mut [Box<Frame>],
        stack: &mut identity::OperandStack,
        heap: &mut Heap,
        program: &Program,
        executable_roots: &ExecutableRoots,
        fast_int_cache: &mut FastIntCache,
        fast_int_captured: &mut Vec<i64>,
        fast_int_vals: &mut Vec<i64>,
        fast_int_locals: &mut Vec<i64>,
        fast_int_calls: &mut Vec<(u32, u32)>,
        pc: &mut usize,
        consumed: &mut usize,
    ) -> Option<bool> {
        match instruction {
            Instruction::CollectionTransformNext { end } => {
                if *end >= code_len {
                    return None;
                }
                if active_type_trackers == 0 {
                    let frame = frames.last_mut().unwrap();
                    let builder = frame.builders.last().copied();
                    if let Some(run) = frame.collection_transform.as_mut()
                        && let Some((steps, finished)) = run.try_fast_member_chain_bulk(
                            heap,
                            builder,
                            program,
                            executable_roots,
                            max_steps.saturating_sub(*consumed),
                        )
                    {
                        *consumed = consumed.saturating_add(steps);
                        if finished {
                            *pc = *end;
                            return Some(true);
                        }
                        if *consumed >= max_steps {
                            return None;
                        }
                    }
                }
                let run = frames.last_mut().unwrap().collection_transform.as_mut()?;
                match run.try_fast_map_next(heap, stack) {
                    Some(true) => {
                        *pc += 1;
                        Some(false)
                    }
                    Some(false) => {
                        *pc = *end;
                        Some(false)
                    }
                    None => None,
                }
            }
            Instruction::IntSeqNext { end } => {
                if *end >= code_len {
                    return None;
                }
                if active_type_trackers == 0
                    && !profiling_enabled
                    && poll_fast_int_seq_bulk(
                        frames,
                        heap,
                        program,
                        executable_roots,
                        fast_int_cache,
                        fast_int_captured,
                        fast_int_vals,
                        fast_int_locals,
                        fast_int_calls,
                        consumed,
                        max_steps,
                    )
                {
                    *pc = *end;
                    return Some(true);
                }
                let run = frames.last_mut().unwrap().int_seq_run.as_mut()?;
                match run.try_fast_next(heap, stack) {
                    Some(true) => {
                        *pc += 1;
                        Some(false)
                    }
                    Some(false) => {
                        *pc = *end;
                        Some(false)
                    }
                    None => None,
                }
            }
            Instruction::IntSeqAccept => {
                if stack.len() <= base {
                    return None;
                }
                let frame = frames.last_mut().unwrap();
                let builder = frame.builders.last().copied();
                let run = frame.int_seq_run.as_mut()?;
                if run.try_fast_accept(heap, builder, stack) {
                    *pc += 1;
                    Some(false)
                } else {
                    None
                }
            }
            Instruction::EndCollection => {
                let frame = frames.last_mut().unwrap();
                if let Some(&id) = frame.builders.last()
                    && let Ok(obj) = heap.get(id)
                    && !obj.members.is_empty()
                    && !matches!(
                        obj.collection_kind,
                        CollectionKind::List | CollectionKind::Set | CollectionKind::Map
                    )
                {
                    frame.builders.pop();
                    stack.push_raw(Value::Object(id));
                    *pc += 1;
                    Some(false)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    #[allow(clippy::too_many_arguments, clippy::vec_box)]
    fn poll_fast_call_arm<'a>(
        arity: usize,
        method: bool,
        active_type_trackers: usize,
        profiling_enabled: bool,
        max_steps: usize,
        frames: &mut Vec<Box<Frame>>,
        frame_pool: &mut Vec<Box<Frame>>,
        stack: &mut identity::OperandStack,
        heap: &mut Heap,
        program: &'a Program,
        executable_roots: &ExecutableRoots,
        verified_strict_collections: &mut VerifiedStrictMap,
        fast_int_cache: &mut FastIntCache,
        fast_int_captured: &mut Vec<i64>,
        fast_int_vals: &mut Vec<i64>,
        fast_int_locals: &mut Vec<i64>,
        fast_int_calls: &mut Vec<(u32, u32)>,
        block: &mut usize,
        code: &mut &'a [Instruction],
        pc: &mut usize,
        base: &mut usize,
        consumed: &mut usize,
    ) -> Option<bool> {
        if stack.len() < *base + arity + 1 || frames.len() >= 4096 {
            return None;
        }
        let fn_idx = stack.len() - arity - 1;
        let Value::Function(id) = stack[fn_idx] else {
            return None;
        };
        let Ok(object) = heap.get(id) else {
            return None;
        };
        if object.native_function().is_some() || object.amendment().is_some() {
            return None;
        }
        let function = object.function.as_ref()?;
        if (!function.method && method) || function.arity != arity {
            return None;
        }
        let target_block = function.block;
        // Inline single-hash fast path for `Map.put(k, v)` on plain strict Maps with scalar keys.
        if arity == 2
            && method
            && target_block == program.map_put_block
            && active_type_trackers == 0
            && !profiling_enabled
            && *consumed + 4 <= max_steps
            && let Some(Value::Object(source)) = function.captured_this
            && matches!(
                stack[fn_idx + 1],
                Value::String(_) | Value::Int(_) | Value::Bool(_)
            )
            && let Ok(old) = heap.get(source)
            && old.collection_kind == CollectionKind::Map
            && old.parent.is_none()
            && !old.has_object_collection_key
            && old.map_key_order().is_none()
        {
            let target = fast_map_put_inline(
                heap,
                verified_strict_collections,
                source,
                &stack[fn_idx + 1],
                &stack[fn_idx + 2],
            )?;
            let _ = stack.pop();
            let _ = stack.pop();
            let Some(Value::Function(_)) = stack.pop() else {
                unreachable!()
            };
            stack.push_raw(Value::Object(target));
            *pc += 1;
            *consumed += 4;
            return Some(true);
        }
        // Speculative pure-i64 FastIntBlock path for hot recursive / arithmetic functions.
        if active_type_trackers == 0
            && !profiling_enabled
            && arity <= 4
            && stack[fn_idx + 1..]
                .iter()
                .all(|v| matches!(v, Value::Int(_)))
            && poll_fast_call_speculative_int(
                target_block,
                arity,
                id,
                object,
                fn_idx,
                stack,
                heap,
                program,
                executable_roots,
                fast_int_cache,
                fast_int_captured,
                fast_int_vals,
                fast_int_locals,
                fast_int_calls,
                consumed,
                max_steps,
            )
        {
            *pc += 1;
            return Some(true);
        }
        let target_code = if target_block == *block {
            *code
        } else {
            program.blocks.get(target_block).map(Vec::as_slice)?
        };
        let next_base = poll_fast_call_push_frame(
            frames,
            frame_pool,
            stack,
            program,
            id,
            object,
            function,
            target_block,
            arity,
            fn_idx,
            *pc,
        );
        *block = target_block;
        *code = target_code;
        *pc = 0;
        *base = next_base;
        Some(false)
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    #[allow(clippy::too_many_arguments, clippy::vec_box)]
    fn poll_fast_return_arm<'a>(
        max_steps: usize,
        frames: &mut Vec<Box<Frame>>,
        frame_pool: &mut Vec<Box<Frame>>,
        stack: &mut identity::OperandStack,
        heap: &mut Heap,
        program: &'a Program,
        inplace_loop_cache: &mut (usize, usize, usize, usize, bool),
        finished_top_result: &mut Option<Value>,
        block: &mut usize,
        code: &mut &'a [Instruction],
        pc: &mut usize,
        base: &mut usize,
        consumed: &mut usize,
    ) -> bool {
        if stack.len() != *base + 1 {
            return false;
        }
        let top_frame = frames.last().unwrap();
        if !top_frame.fast_call_frame && !top_frame.is_fast_returnable() {
            let Some(caller_block) =
                poll_fast_return_force_publish(frames, frame_pool, stack, heap, pc, base, consumed)
            else {
                return false;
            };
            if caller_block != *block {
                let Some(caller_code) = program.blocks.get(caller_block).map(Vec::as_slice) else {
                    return false;
                };
                *block = caller_block;
                *code = caller_code;
            }
            return true;
        }
        if frames.len() == 1 && *base == 0 {
            let result = stack.pop().unwrap();
            let mut finished = frames.pop().unwrap();
            if frame_pool.len() < 64 {
                finished.force = None;
                finished.prepared_hashes = None;
                finished.fast_reset_for_pool();
                frame_pool.push(finished);
            }
            *finished_top_result = Some(result);
            *consumed += 1;
            return false;
        }
        if top_frame.fast_call_frame
            && *consumed + 5 <= max_steps
            && let Some(next_caller_block) = poll_fast_return_inplace(
                frames,
                frame_pool,
                stack,
                heap,
                program,
                inplace_loop_cache,
                *block,
                pc,
                base,
                consumed,
            )
        {
            if let Some(caller_block) = next_caller_block {
                *block = caller_block;
                *code = program.blocks.get(caller_block).unwrap().as_slice();
            }
            return true;
        }
        let mut finished = frames.pop().unwrap();
        if frame_pool.len() < 64 {
            finished.fast_reset_for_pool();
            frame_pool.push(finished);
        }
        let caller = frames.last_mut().unwrap();
        caller.callsite_hidden = false;
        let caller_block = caller.block;
        *pc = caller.pc;
        *base = caller.base;
        *consumed += 1;
        if !caller.fast_call_frame && (caller.has_pending_run() || caller.prepared_hashes.is_some())
        {
            return false;
        }
        if caller_block != *block {
            let Some(caller_code) = program.blocks.get(caller_block).map(Vec::as_slice) else {
                return false;
            };
            *block = caller_block;
            *code = caller_code;
        }
        true
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn poll_fast_run(&mut self, max_steps: usize) -> usize {
        let Some(top) = self.frames.last() else {
            return 0;
        };
        if top.has_pending_run() || top.prepared_hashes.is_some() {
            return 0;
        }
        let mut block = top.block;
        let Some(mut code) = self.program.blocks.get(block).map(Vec::as_slice) else {
            return 0;
        };
        let mut pc = top.pc;
        let mut base = top.base;

        let program = &*self.program;
        let frames = &mut self.frames;
        let frame_pool = &mut self.frame_pool;
        let stack = &mut self.stack;
        let heap = &mut self.heap;
        let executable_roots = &self.executable_roots;
        let resolved_declarations = &self.resolved_declarations;
        let type_parent_defaults = &self.type_parent_defaults;
        let verified_strict_collections = &mut self.verified_strict_collections;
        let builtin_fast_classes = self.builtin_fast_classes;
        let active_type_trackers = self.active_type_trackers;
        let profiling_enabled = self.profiling_enabled;
        let fast_int_cache = &mut self.fast_int_cache;
        let fast_int_captured = &mut self.fast_int_captured;
        let fast_int_vals = &mut self.fast_int_vals;
        let fast_int_locals = &mut self.fast_int_locals;
        let fast_int_calls = &mut self.fast_int_calls;
        let scratch_utf8 = &mut self.scratch_utf8;
        let mut finished_top_result: Option<Value> = None;
        // Cached in-place loop shape: (callee_block, caller_block, caller_pc, end_target, is_transform_map)
        let mut inplace_loop_cache: (usize, usize, usize, usize, bool) =
            (usize::MAX, usize::MAX, usize::MAX, 0, false);

        // Per-run inline caches: nothing inside `poll_fast_run` mutates
        // `executable_roots`, `local_kind`, `obj.cache`, or `method_call_caches`.
        let mut cur_exec_block: usize = usize::MAX;
        let mut cur_exec_root: Option<ExecutableOwnerId> = None;
        let mut last_bind_ok: [Option<BindOkCacheEntry>; 2] = [None, None];
        let mut last_bind_next: usize = 0;
        let mut method_cache: [(usize, usize, ObjectId, ObjectId); 2] = [(
            usize::MAX,
            usize::MAX,
            ObjectId {
                heap: 0,
                index: 0,
                generation: 0,
            },
            ObjectId {
                heap: 0,
                index: 0,
                generation: 0,
            },
        ); 2];
        let mut method_cache_next: usize = 0;
        let mut prep_method_cache: [Option<(ExecutableOwnerId, usize, usize, ObjectId)>; 4] =
            [None; 4];
        let mut prep_method_next: usize = 0;
        let mut module_member_cache: ModuleMemberCache = [None, None, None, None];
        let mut module_member_next: usize = 0;

        let mut consumed = 0usize;
        while consumed < max_steps {
            let Some(instruction) = code.get(pc) else {
                break;
            };
            match instruction {
                Instruction::Observe(_) | Instruction::ObserveNativeLiteral { .. }
                    if active_type_trackers == 0 =>
                {
                    pc += 1;
                }
                Instruction::PrepareModuleImports(unit) => {
                    if program
                        .units
                        .get(unit.0 as usize)
                        .is_some_and(|u| u.import_order.is_empty())
                    {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::LoadLocal(depth) => {
                    let locals = &frames.last().unwrap().environment.locals;
                    let Some(offset) = depth.checked_add(1) else {
                        break;
                    };
                    let Some(index) = locals.len().checked_sub(offset) else {
                        break;
                    };
                    stack.push_raw(locals[index].clone());
                    pc += 1;
                }
                Instruction::Constant(value) => {
                    stack.push_raw(value.clone());
                    pc += 1;
                }
                Instruction::Pop => {
                    if stack.len() <= base {
                        break;
                    }
                    stack.pop();
                    pc += 1;
                }
                Instruction::AddIntConstant(right) => {
                    if stack.len() <= base {
                        break;
                    }
                    if let Some(Value::Int(left)) = stack.last_mut()
                        && let Some(sum) = left.get().checked_add(*right)
                    {
                        *left = crate::value_identity::Number::from(sum).boxed();
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::Add
                    if stack.len() >= base + 2
                        && frames.last().unwrap().collection_addition.is_none()
                        && matches!(
                            (&stack[stack.len() - 2], &stack[stack.len() - 1]),
                            (Value::Int(_), Value::Int(_))
                        ) =>
                {
                    let len = stack.len();
                    let (Value::Int(l), Value::Int(r)) = (&stack[len - 2], &stack[len - 1]) else {
                        unreachable!()
                    };
                    let Some(sum) = l.get().checked_add(r.get()) else {
                        break;
                    };
                    let _ = stack.pop();
                    if let Some(Value::Int(slot)) = stack.last_mut() {
                        *slot = crate::value_identity::Number::from(sum).boxed();
                    }
                    pc += 1;
                }
                Instruction::StoreLocal(_)
                | Instruction::Duplicate
                | Instruction::Swap
                | Instruction::Not
                | Instruction::CheckLogicalLeft { .. }
                | Instruction::CheckLogicalRight { .. }
                | Instruction::CheckBoolean
                | Instruction::NonNull
                | Instruction::StripNullDefault
                | Instruction::PopLocal
                | Instruction::LoadThis
                | Instruction::LoadOuter
                | Instruction::LoadModule
                | Instruction::CheckInterpolate => {
                    if Self::poll_fast_load_and_stack(instruction, base, frames, stack) {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::Jump(target) => {
                    if *target >= code.len() {
                        break;
                    }
                    pc = *target;
                }
                Instruction::JumpIfFalse(target) => {
                    if stack.len() <= base || *target >= code.len() {
                        break;
                    }
                    if matches!(stack.last(), Some(Value::Bool(_))) {
                        let Some(Value::Bool(cond)) = stack.pop() else {
                            unreachable!()
                        };
                        pc = if cond { pc + 1 } else { *target };
                    } else {
                        break;
                    }
                }
                Instruction::JumpIfNull(target) => {
                    if stack.len() <= base || *target >= code.len() {
                        break;
                    }
                    let is_null = stack.pop().unwrap().is_null();
                    pc = if is_null { *target } else { pc + 1 };
                }
                Instruction::JumpIfNotNull(target) => {
                    if stack.len() <= base || *target >= code.len() {
                        break;
                    }
                    let is_null = stack.pop().unwrap().is_null();
                    pc = if !is_null { *target } else { pc + 1 };
                }
                Instruction::Add
                | Instruction::Subtract
                | Instruction::Multiply
                | Instruction::Less
                | Instruction::LessEqual
                | Instruction::Greater
                | Instruction::GreaterEqual
                | Instruction::FinishInterpolation(_)
                | Instruction::ToString => {
                    if Self::poll_fast_arith_and_cmp(instruction, base, frames, stack, scratch_utf8)
                    {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::Equal | Instruction::NotEqual => {
                    if stack.len() < base + 2 {
                        break;
                    }
                    if poll_fast_equal(stack, matches!(instruction, Instruction::NotEqual)) {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::Subscript { .. } => {
                    if stack.len() < base + 2 {
                        break;
                    }
                    if poll_fast_subscript(heap, stack) {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::GetMember(name) => {
                    if stack.len() <= base {
                        break;
                    }
                    if active_type_trackers == 0
                        && !profiling_enabled
                        && name.as_utf8_bytes() == Some(b"keys")
                        && frames.last().unwrap().method_call_site.is_none()
                        && let Some(&Value::Object(recv_id)) = stack.last()
                        && let Ok(obj) = heap.get(recv_id)
                        && obj.collection_kind == CollectionKind::Map
                        && obj.parent.is_none()
                        && obj.map_key_order().is_none()
                        && matches!(
                            code.get(pc + 1),
                            Some(Instruction::GetMethod(m)) if m.as_utf8_bytes() == Some(b"toList")
                        )
                    {
                        let method_pc = pc + 1;
                        let skip = match (
                            code.get(method_pc + 1),
                            code.get(method_pc + 2),
                            code.get(method_pc + 3),
                        ) {
                            (
                                Some(Instruction::PrepareMethodCall {
                                    lookup,
                                    arity: 0,
                                    after_arguments: false,
                                }),
                                Some(Instruction::PrepareMethodCall {
                                    lookup: l2,
                                    arity: 0,
                                    after_arguments: true,
                                }),
                                Some(Instruction::Call {
                                    arity: 0,
                                    method: true,
                                }),
                            ) if *lookup == method_pc && *l2 == method_pc => 5,
                            (
                                Some(Instruction::PrepareMethodCall {
                                    lookup, arity: 0, ..
                                }),
                                Some(Instruction::Call {
                                    arity: 0,
                                    method: true,
                                }),
                                _,
                            ) if *lookup == method_pc => 4,
                            (
                                Some(Instruction::Call {
                                    arity: 0,
                                    method: true,
                                }),
                                _,
                                _,
                            ) => 3,
                            _ => 0,
                        };
                        if skip > 0 && consumed + skip <= max_steps {
                            let map_index = obj.map_index();
                            let order = map_index.insertion_order();
                            if order.len() == obj.length {
                                let mut keys = Vec::with_capacity(order.len());
                                let mut approx_bytes =
                                    order.len().saturating_mul(std::mem::size_of::<Value>());
                                let mut ok = true;
                                for &idx in order.iter() {
                                    if let Some(entry) = map_index.entry(idx) {
                                        if let Value::String(s) = &entry.key {
                                            approx_bytes =
                                                approx_bytes.saturating_add(s.len_bytes());
                                        }
                                        keys.push(entry.key.clone());
                                    } else {
                                        ok = false;
                                        break;
                                    }
                                }
                                if ok {
                                    heap.note_external_allocation(approx_bytes);
                                    let list_id = heap.allocate_strict_list(keys);
                                    let Some(Value::Object(_)) = stack.pop() else {
                                        unreachable!()
                                    };
                                    stack.push_raw(Value::Object(list_id));
                                    pc += skip;
                                    consumed += skip;
                                    continue;
                                }
                            }
                        }
                    }
                    if poll_fast_get_member(heap, stack, name) {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::GetProperty {
                    name,
                    owner_depth,
                    local,
                } => {
                    if poll_fast_get_property(
                        frames,
                        stack,
                        heap,
                        name,
                        *owner_depth,
                        *local,
                        block,
                        pc,
                        &mut module_member_cache,
                        &mut module_member_next,
                    ) {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::GetImplicitProperty(name) => {
                    if poll_fast_get_implicit(frames, stack, heap, name, false) {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::GetImplicitMethod(name) => {
                    if poll_fast_get_implicit(frames, stack, heap, name, true) {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::GetMethod(name) => {
                    if stack.len() <= base || frames.last().unwrap().method_call_site.is_some() {
                        break;
                    }
                    let Some((skip, extra_steps)) = poll_fast_get_method(
                        name,
                        code,
                        pc,
                        block,
                        consumed,
                        max_steps,
                        active_type_trackers,
                        profiling_enabled,
                        frames,
                        stack,
                        heap,
                        program,
                        executable_roots,
                        verified_strict_collections,
                        &mut cur_exec_block,
                        &mut cur_exec_root,
                        &mut prep_method_cache,
                        &mut prep_method_next,
                        &mut module_member_cache,
                        &mut module_member_next,
                        fast_int_cache,
                        fast_int_captured,
                        fast_int_vals,
                        fast_int_locals,
                        fast_int_calls,
                    ) else {
                        break;
                    };
                    pc += skip;
                    consumed += skip + extra_steps;
                    continue;
                }
                Instruction::MakeFunction {
                    block: fn_block,
                    arity,
                    method,
                    capture_custom_this,
                } => {
                    if *method
                        || *capture_custom_this
                        || !poll_fast_make_function(frames, stack, heap, program, *fn_block, *arity)
                    {
                        break;
                    }
                    pc += 1;
                }
                Instruction::ResolvedInferredParent { cache: true, .. }
                | Instruction::GenericConstructorParent { cache: true, .. } => {
                    if let Some(value) = type_parent_defaults.get(&(block, pc)) {
                        stack.push_raw(value.clone());
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::ResolvedClass(ty) => {
                    if poll_fast_resolved_class(frames, stack, heap, resolved_declarations, ty) {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::CheckType(ty) => {
                    if stack.len() <= base {
                        break;
                    }
                    let val = stack.last().unwrap();
                    if fast_eval_type_in_poll(
                        ty,
                        val,
                        &frames.last().unwrap().environment,
                        heap,
                        resolved_declarations,
                        program,
                        builtin_fast_classes,
                        None,
                        Some(&mut *verified_strict_collections),
                        active_type_trackers == 0,
                        0,
                    ) == Some(true)
                    {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::TestType(ty) => {
                    if stack.len() <= base {
                        break;
                    }
                    let val = stack.last().unwrap();
                    if let Some(matched) = fast_eval_type_in_poll(
                        ty,
                        val,
                        &frames.last().unwrap().environment,
                        heap,
                        resolved_declarations,
                        program,
                        builtin_fast_classes,
                        None,
                        Some(&mut *verified_strict_collections),
                        active_type_trackers == 0,
                        0,
                    ) {
                        let _ = stack.pop();
                        stack.push_raw(Value::Bool(matched));
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::ReflectCall(operation) => {
                    if poll_fast_reflect_call(frames, stack, heap, *operation) {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::BindLocal { depth, ty } => {
                    if stack.len() <= base {
                        break;
                    }
                    if poll_fast_bind_local(
                        *depth,
                        ty,
                        block,
                        pc,
                        active_type_trackers,
                        frames,
                        stack,
                        heap,
                        program,
                        executable_roots,
                        resolved_declarations,
                        verified_strict_collections,
                        builtin_fast_classes,
                        &mut cur_exec_block,
                        &mut cur_exec_root,
                        &mut last_bind_ok,
                        &mut last_bind_next,
                    ) {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::GetMethodProperty {
                    name,
                    owner_depth,
                    local,
                } => {
                    if poll_fast_get_method_property(
                        frames,
                        stack,
                        heap,
                        executable_roots,
                        name,
                        *owner_depth,
                        *local,
                        block,
                        pc,
                        &mut cur_exec_block,
                        &mut cur_exec_root,
                        &mut method_cache,
                        &mut method_cache_next,
                    ) {
                        pc += 1;
                    } else {
                        break;
                    }
                }
                Instruction::PrepareMethodCall {
                    lookup,
                    arity,
                    after_arguments,
                } => {
                    if !poll_fast_prepare_method_call(
                        *lookup,
                        *arity,
                        *after_arguments,
                        code,
                        block,
                        frames,
                        stack,
                        heap,
                        executable_roots,
                        &mut cur_exec_block,
                        &mut cur_exec_root,
                        &mut prep_method_cache,
                        &mut prep_method_next,
                    ) {
                        break;
                    }
                    pc += 1;
                }
                Instruction::CollectionTransformNext { .. }
                | Instruction::IntSeqNext { .. }
                | Instruction::IntSeqAccept
                | Instruction::EndCollection => {
                    match Self::poll_fast_collection_step(
                        instruction,
                        code.len(),
                        base,
                        active_type_trackers,
                        profiling_enabled,
                        max_steps,
                        frames,
                        stack,
                        heap,
                        program,
                        executable_roots,
                        fast_int_cache,
                        fast_int_captured,
                        fast_int_vals,
                        fast_int_locals,
                        fast_int_calls,
                        &mut pc,
                        &mut consumed,
                    ) {
                        Some(true) => continue,
                        Some(false) => {}
                        None => break,
                    }
                }
                Instruction::Call { arity, method } => {
                    match Self::poll_fast_call_arm(
                        *arity,
                        *method,
                        active_type_trackers,
                        profiling_enabled,
                        max_steps,
                        frames,
                        frame_pool,
                        stack,
                        heap,
                        program,
                        executable_roots,
                        verified_strict_collections,
                        fast_int_cache,
                        fast_int_captured,
                        fast_int_vals,
                        fast_int_locals,
                        fast_int_calls,
                        &mut block,
                        &mut code,
                        &mut pc,
                        &mut base,
                        &mut consumed,
                    ) {
                        Some(true) => continue,
                        Some(false) => {}
                        None => break,
                    }
                }
                Instruction::Return => {
                    if Self::poll_fast_return_arm(
                        max_steps,
                        frames,
                        frame_pool,
                        stack,
                        heap,
                        program,
                        &mut inplace_loop_cache,
                        &mut finished_top_result,
                        &mut block,
                        &mut code,
                        &mut pc,
                        &mut base,
                        &mut consumed,
                    ) {
                        continue;
                    }
                    break;
                }
                _ => break,
            }
            consumed += 1;
        }
        if let Some(frame) = frames.last_mut() {
            frame.pc = pc;
        }
        self.instructions += consumed as u64;
        if let Some(result) = finished_top_result {
            self.inputs.clear();
            self.state = State::Finished(Ok(result));
        }
        consumed
    }

    pub fn resume(
        &mut self,
        id: u64,
        result: Result<Value, RuntimeError>,
    ) -> Result<(), RuntimeError> {
        match &self.state {
            State::Waiting(PendingRequest::Read(request)) if request.id == id => {}
            State::Closed => {
                return Err(RuntimeError::new(ErrorKind::Closed, "evaluator is closed"));
            }
            _ => {
                return Err(RuntimeError::new(
                    ErrorKind::Host,
                    "stale or unexpected Host completion",
                ));
            }
        }
        match result {
            Ok(value) => {
                self.heap.validate_value(&value)?;
                self.stack.push(value);
                self.state = State::Running;
            }
            Err(error) => self.fail(error),
        }
        Ok(())
    }

    pub fn acknowledge_log(
        &mut self,
        id: u64,
        completion: Result<(), LoggerFailure>,
    ) -> Result<(), RuntimeError> {
        if !matches!(&self.state, State::Waiting(PendingRequest::Log(request)) if request.id == id)
        {
            return Err(RuntimeError::new(
                ErrorKind::Host,
                "stale or unexpected Host completion",
            ));
        }
        match completion {
            Ok(()) => {
                self.finish_log_delivery()?;
            }
            Err(error) => self.fail(RuntimeError::callback_failure(
                crate::logging::CallbackOrigin::LogDelegate,
                error.message,
            )),
        }
        Ok(())
    }

    pub(crate) fn close_from_callback(&mut self, id: u64) -> Result<(), RuntimeError> {
        if !matches!(&self.state, State::Waiting(request @ (PendingRequest::Read(_) | PendingRequest::Log(_) | PendingRequest::TransformFrame(_) | PendingRequest::Module(_) | PendingRequest::Glob(_))) if request.id() == id)
        {
            return Err(RuntimeError::new(
                ErrorKind::Host,
                "stale or unexpected Host completion",
            ));
        }
        self.callback_closing = true;
        Ok(())
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.callback_closing
    }

    /// The actual module receiver, including one whose initialization is suspended.
    pub fn primary_module(&self) -> Option<Value> {
        let is_primary_unit = |unit: crate::modules::UnitId| {
            self.program.units.get(unit.0 as usize).is_some_and(|info| {
                !info.standard_library
                    && match self.program.module_template {
                        Some(template) => info.template == template,
                        None => unit == crate::modules::UnitId(0),
                    }
            })
        };
        self.suspended
            .iter()
            .flat_map(|context| &context.frames)
            .chain(self.frames.iter())
            .flat_map(|frame| &frame.environment.scopes)
            .map(|scope| scope.receiver)
            .find(|id| {
                self.heap
                    .get(*id)
                    .is_ok_and(|object| object.module_unit.is_some_and(is_primary_unit))
            })
            .map(Value::Object)
            .or_else(|| match &self.state {
                State::Finished(Ok(Value::Object(id)))
                    if self
                        .heap
                        .get(*id)
                        .is_ok_and(|object| object.module_unit.is_some_and(is_primary_unit)) =>
                {
                    Some(Value::Object(*id))
                }
                _ => None,
            })
    }

    pub fn expression_string_needs_conversion(&self, value: &Value) -> bool {
        self.is_reference(value)
            || self.is_map(value)
            || self.is_set(value)
            || self.is_list(value)
            || matches!(value, Value::TypeAlias(_))
    }

    /// Cancellation terminates the active computation; a later start has fresh stack state.
    pub fn cancel(&mut self) {
        if matches!(self.state, State::Running | State::Waiting(_)) || !self.suspended.is_empty() {
            loop {
                self.fail(RuntimeError::new(
                    ErrorKind::Cancelled,
                    "evaluation cancelled",
                ));
                if self.suspended.is_empty() {
                    break;
                }
                self.restore_context();
            }
        }
        self.schema_roots.clear();
        self.fact_tracker = None;
        self.active_type_trackers = 0;
        self.public_primary = None;
        self.log_buffer.clear();
        self.callback_closing = false;
    }
}

fn empty_module_cache_arc() -> Arc<modules::ModuleCache> {
    static EMPTY: std::sync::OnceLock<Arc<modules::ModuleCache>> = std::sync::OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(modules::ModuleCache::default())))
}
fn empty_singleton_map_arc() -> Arc<BTreeMap<usize, ObjectId>> {
    static EMPTY: std::sync::OnceLock<Arc<BTreeMap<usize, ObjectId>>> = std::sync::OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(BTreeMap::new())))
}
fn empty_builtin_classes_arc() -> Arc<BTreeMap<classes::BuiltinClass, ObjectId>> {
    static EMPTY: std::sync::OnceLock<Arc<BTreeMap<classes::BuiltinClass, ObjectId>>> =
        std::sync::OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(BTreeMap::new())))
}
fn empty_resolved_decls_arc() -> Arc<ResolvedDeclMap> {
    static EMPTY: std::sync::OnceLock<Arc<ResolvedDeclMap>> = std::sync::OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(crate::heap::FastMap::default())))
}
fn empty_type_parent_defaults_arc() -> Arc<crate::heap::FastMap<(usize, usize), Value>> {
    static EMPTY: std::sync::OnceLock<Arc<crate::heap::FastMap<(usize, usize), Value>>> =
        std::sync::OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(crate::heap::FastMap::default())))
}
fn empty_value_vec_arc() -> Arc<Vec<Value>> {
    static EMPTY: std::sync::OnceLock<Arc<Vec<Value>>> = std::sync::OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(Vec::new())))
}

impl Vm {
    pub fn close(&mut self) {
        self.suspended = Vec::new();
        self.frames = Vec::new();
        self.frame_pool = Vec::new();
        self.stack = identity::OperandStack::default();
        self.inputs = Vec::new();
        self.state = State::Closed;
        self.log_buffer = Vec::new();
        self.context = EvaluationContext::default();
        self.public_primary = None;
        self.modules_original.clear();
        self.modules_stdlib = empty_module_cache_arc();
        self.modules_resolved.clear();
        self.resources.clear();
        self.class_singletons = empty_singleton_map_arc();
        self.class_init_frames.clear();
        self.pending_classes.clear();
        self.builtin_classes = empty_builtin_classes_arc();
        self.builtin_fast_classes = FastBuiltinClasses::default();
        self.alias_singletons = empty_singleton_map_arc();
        self.empty_collections = [None; 3];
        self.empty_objects = [None; 3];
        self.resolved_declarations = empty_resolved_decls_arc();
        self.custom_this_declarations.clear();
        self.resolved_instruction_types.clear();
        self.resolved_property_types.clear();
        self.type_parent_defaults = empty_type_parent_defaults_arc();
        self.verified_strict_collections.clear();
        self.executable_roots.clear();
        self.code_arenas = Vec::new();
        self.declaration_roots_dirty = true;
        self.declaration_roots_lens = (0, 0, 0, 0, 0, 0);
        self.unowned_declaration_roots = empty_value_vec_arc();
        self.public_operation_entries.clear();
        self.query_cache = Vec::new();
        self.fact_tracker = None;
        self.active_type_trackers = 0;
        self.session_root = None;
        self.schema_roots.clear();
        self.uncached_module_uris.clear();
        self.cached_module_uris.clear();
        self.last_warm_module = None;
        self.fast_int_cache.clear();
        self.pure_shallow_blocks.clear();
        self.fast_int_captured = Vec::new();
        self.fast_int_vals = Vec::new();
        self.fast_int_locals = Vec::new();
        self.fast_int_calls = Vec::new();
        self.scratch_utf8 = String::new();
        self.gc_threshold = MIN_GC_THRESHOLD;
        self.last_gc_arenas = 0;
        self.gc_epoch = self.gc_epoch.wrapping_add(1);
        self.heap.release();
        self.program = Program::empty_shared();
    }

    pub fn is_closed(&self) -> bool {
        matches!(self.state, State::Closed)
    }
    pub(crate) fn is_set(&self, value: &Value) -> bool {
        matches!(value, Value::Object(id) if self.heap.get(*id).is_ok_and(|object| object.collection_kind == crate::heap::CollectionKind::Set))
    }

    pub(crate) fn is_list(&self, value: &Value) -> bool {
        matches!(value, Value::Object(id) if self.heap.get(*id).is_ok_and(|object| object.collection_kind == crate::heap::CollectionKind::List))
    }

    pub(crate) fn is_map(&self, value: &Value) -> bool {
        matches!(value, Value::Object(id) if self.heap.get(*id).is_ok_and(|object| object.collection_kind == crate::heap::CollectionKind::Map))
    }

    pub(crate) fn is_reference(&self, value: &Value) -> bool {
        matches!(value,Value::Object(id) if self.heap.get(*id).is_ok_and(|object| object.reference().is_some()))
    }

    pub fn heap_stats(&self) -> HeapStats {
        self.heap.stats()
    }

    pub(crate) fn enable_auto_gc(&mut self) {
        self.auto_gc = true;
    }

    pub(crate) fn set_session_root(&mut self, root: Option<Value>) {
        self.session_root = root;
    }

    pub(crate) fn maybe_auto_gc_between_operations(&mut self) {
        if !self.auto_gc || !self.frames.is_empty() || !self.suspended.is_empty() {
            return;
        }
        #[cfg(target_arch = "wasm32")]
        const BETWEEN_OP_GC_THRESHOLD: usize = 2048;
        #[cfg(not(target_arch = "wasm32"))]
        const BETWEEN_OP_GC_THRESHOLD: usize = 8192;
        #[cfg(target_arch = "wasm32")]
        const EXTERNAL_GC_THRESHOLD_BYTES: usize = 2 * 1024 * 1024;
        #[cfg(not(target_arch = "wasm32"))]
        const EXTERNAL_GC_THRESHOLD_BYTES: usize = 8 * 1024 * 1024;
        if self.heap.allocations_since_gc() < BETWEEN_OP_GC_THRESHOLD
            && self.heap.external_bytes_since_gc() < EXTERNAL_GC_THRESHOLD_BYTES
            && self.code_arenas.len() < self.last_gc_arenas.saturating_add(64)
            && self.public_operation_entries.len() < 64
        {
            return;
        }
        self.public_primary = None;
        if matches!(self.state, State::Finished(_)) {
            self.state = State::Idle;
        }
        // Keep up to 8 warm query executables for currently cached modules alive across
        // automatic inter-operation GC so hot persistent queries don't constantly recompile.
        let mut keep_roots: Vec<Value> = Vec::new();
        if !self.query_cache.is_empty() && !self.cached_module_uris.is_empty() {
            let mut cached_units: BTreeSet<crate::modules::UnitId> = BTreeSet::new();
            for uri in &self.cached_module_uris {
                if let Some(modules::CachedModule::Value(id)) = self.modules_original.get_ref(uri)
                    && let Ok(obj) = self.heap.get(*id)
                    && let Some(unit) = obj.module_unit
                {
                    cached_units.insert(unit);
                }
            }
            for cached in self.query_cache.iter().rev() {
                if cached_units.contains(&cached.unit) && self.heap.executable_is_live(cached.owner)
                {
                    keep_roots.push(cached.owner.root());
                    if keep_roots.len() >= 8 {
                        break;
                    }
                }
            }
        }
        let stats = self.collect(&keep_roots);
        self.gc_threshold = stats.live.saturating_mul(2).max(MIN_GC_THRESHOLD);
        self.last_gc_arenas = self.code_arenas.len();
    }

    pub(super) fn record_cached_module_uris(&mut self, orig: &PklString, res: &PklString) {
        self.cached_module_uris.insert(orig.clone());
        self.cached_module_uris.insert(res.clone());
    }

    pub(super) fn record_uncached_module_uris(&mut self, orig: &PklString, res: &PklString) {
        const MAX_UNCACHED_ALIASES: usize = 8;
        if !self
            .uncached_module_uris
            .iter()
            .any(|(o, r)| o == orig && r == res)
        {
            self.uncached_module_uris
                .push_back((orig.clone(), res.clone()));
        }
        while self.uncached_module_uris.len() > MAX_UNCACHED_ALIASES {
            if let Some((old_orig, old_res)) = self.uncached_module_uris.pop_front() {
                if !self.cached_module_uris.contains(&old_orig) {
                    self.modules_original.remove(old_orig);
                    self.last_warm_module = None;
                }
                if !self.cached_module_uris.contains(&old_res) {
                    self.modules_resolved.remove(old_res);
                }
            }
        }
    }
    pub fn instructions_executed(&self) -> u64 {
        self.instructions
    }
    pub fn member_evaluations(&self) -> u64 {
        self.member_evaluations
    }

    pub fn member_state(
        &self,
        receiver: ObjectId,
        name: impl Into<PklString>,
    ) -> Result<LazyState, RuntimeError> {
        let name = name.into();
        let key = CacheKey {
            entry: false,
            owner: None,
            name,
            method: false,
        };
        Ok(match self.heap.get(receiver)?.cache_get(&key) {
            Some(CacheEntry::Evaluating) => LazyState::Evaluating,
            Some(CacheEntry::Completed(v)) => LazyState::Completed(v.clone()),
            None => LazyState::Unevaluated,
        })
    }

    /// Safepoint collection includes suspended frames and externally pinned results.
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub fn collect(&mut self, external_roots: &[Value]) -> HeapStats {
        self.gc_epoch = self.gc_epoch.wrapping_add(1);
        self.last_warm_module = None;
        let mut roots = Vec::with_capacity(external_roots.len() + 64);
        roots.extend_from_slice(external_roots);
        roots.extend(self.session_root.iter().cloned());
        roots.extend(self.schema_roots.iter().cloned());
        roots.extend(self.resources.values().filter_map(Clone::clone));
        roots.extend(self.public_primary.map(Value::Object));
        roots.extend(
            self.suspended
                .iter()
                .filter_map(|context| context.public_primary)
                .map(Value::Object),
        );
        roots.extend(
            self.modules_original
                .values()
                .chain(self.modules_resolved.values())
                .chain(self.modules_stdlib.values())
                .filter_map(|module| match module {
                    modules::CachedModule::Value(id) => Some(Value::Object(*id)),
                    _ => None,
                }),
        );
        for module in self
            .modules_original
            .values()
            .chain(self.modules_resolved.values())
            .chain(self.modules_stdlib.values())
        {
            if let modules::CachedModule::Failed(error) = module {
                error.diagnostic_roots(&mut roots);
            }
        }
        roots.extend(self.builtin_classes.values().copied().map(Value::Class));
        roots.extend(
            self.pending_classes
                .iter()
                .map(|(id, _, _, _)| Value::Class(*id)),
        );
        if self.declaration_roots_dirty
            || self.declaration_root_counts() != self.declaration_roots_lens
        {
            self.declaration_code_roots(&mut roots);
        } else {
            roots.extend(self.unowned_declaration_roots.iter().cloned());
        }
        for (stack, inputs, frames, state) in self
            .suspended
            .iter()
            .map(|context| {
                (
                    &context.stack,
                    &context.inputs,
                    &context.frames,
                    &context.state,
                )
            })
            .chain(std::iter::once((
                &self.stack,
                &self.inputs,
                &self.frames,
                &self.state,
            )))
        {
            roots.extend(
                stack
                    .iter()
                    .filter(|value| value.heap_id().is_some() || matches!(value, Value::Bytes(_)))
                    .cloned(),
            );
            roots.extend(
                inputs
                    .iter()
                    .filter(|value| value.heap_id().is_some() || matches!(value, Value::Bytes(_)))
                    .cloned(),
            );
            match state {
                State::Finished(Ok(value)) => roots.push(value.clone()),
                State::Finished(Err(error)) => error.diagnostic_roots(&mut roots),
                State::Waiting(PendingRequest::TransformFrame(pending)) => {
                    pending.roots(&mut roots)
                }
                _ => (),
            }
            for frame in frames {
                Self::collect_frame_roots(frame, &mut roots);
            }
        }
        if let Some((_, _, trace)) = &self.fact_tracker {
            roots.extend(trace.values().filter_map(|obs| obs.value.roots()));
        }
        let stats = self.heap.collect(&roots);
        self.retire_unreachable_code();
        stats
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn collect_frame_roots(frame: &Frame, roots: &mut Vec<Value>) {
        roots.extend(frame.module_receiver.map(Value::Object));
        roots.extend(
            frame
                .module_load
                .as_ref()
                .and_then(|run| run.receiver)
                .map(Value::Object),
        );
        roots.extend(frame.builders.iter().copied().map(Value::Object));
        for scope in &frame.generator_scopes {
            scope.roots(roots);
        }
        for active in &frame.active_method_calls {
            roots.extend(active.method.map(Value::Function));
            if let Some(type_args) = &active.type_args {
                for arg in type_args {
                    if let Some(env) = &arg.environment {
                        typecheck::environment_roots(env, roots);
                    }
                }
            }
        }
        for arg in frame.environment.method_type_arguments.values() {
            if let Some(env) = &arg.environment {
                typecheck::environment_roots(env, roots);
            }
        }
        roots.extend(frame.prepared_hashes.iter().flatten().cloned());
        roots.extend(
            frame
                .environment
                .locals
                .iter()
                .filter(|value| value.heap_id().is_some() || matches!(value, Value::Bytes(_)))
                .cloned(),
        );
        roots.extend(frame.environment.this_value.iter().cloned());
        roots.extend(frame.environment.outer_value.iter().cloned());
        roots.extend(frame.environment.custom_this.map(|slot| slot.root()));
        roots.extend(frame.environment.executable_owner.map(|owner| owner.root()));
        roots.extend(frame.environment.code_owner.map(|owner| owner.root()));
        roots.extend(
            frame
                .environment
                .local_owners
                .values()
                .map(|(owner, _)| owner.root()),
        );
        roots.extend(frame.function_owner.map(Value::Function));
        roots.extend(frame.amendment_arguments.iter().flatten().cloned());
        roots.extend(
            frame
                .method_call_site
                .as_ref()
                .map(|site| site.executable.root()),
        );
        if frame.glob.is_some()
            || frame.key_search.is_some()
            || frame.collection_join.is_some()
            || frame.mapping_lookup.is_some()
            || frame.analysis.is_some()
            || frame.reflection.is_some()
            || frame.net_run.is_some()
            || frame.syntax_run.is_some()
            || frame.mapping_keys.is_some()
            || frame.lazy_collection_run.is_some()
            || frame.int_seq_run.is_some()
            || frame.collection_addition.is_some()
            || frame.conversion_run.is_some()
            || frame.collection_transform.is_some()
        {
            Self::collect_frame_roots_pending_a(frame, roots);
        }
        if frame.set_order.is_some()
            || frame.set_sequence.is_some()
            || frame.list_ops.is_some()
            || frame.string_transform.is_some()
            || frame.yaml_parse.is_some()
            || frame.json_parse.is_some()
            || frame.pcf_render.is_some()
            || frame.deep_force.is_some()
            || frame.warning.is_some()
            || frame.equality_run.is_some()
            || frame.type_resolution.is_some()
            || frame.generic_default.is_some()
            || frame.type_run.is_some()
        {
            Self::collect_frame_roots_pending_b(frame, roots);
        }
        for scope in &frame.environment.scopes {
            roots.push(Value::Object(scope.receiver));
            roots.push(Value::Object(scope.owner));
        }
        if let Some(force) = &frame.force {
            roots.push(Value::Object(force.receiver));
            roots.push(Value::Object(force.owner));
            roots.extend(force.entry_probe.iter().cloned());
            if let Some(handler) = &force.stolen_cast {
                handler.roots(roots);
            }
            if let Some(copy) = &force.const_receiver {
                roots.push(Value::Object(copy.0));
            }
            for cast in &force.collection_casts {
                typecheck::environment_roots(&cast.environment, roots);
                roots.extend(cast.node.map(|node| node.0.root()));
            }
            roots.extend(
                force
                    .inherited_types
                    .iter()
                    .map(|(_, _, _, owner)| Value::Object(*owner)),
            );
        }
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn collect_frame_roots_pending_a(frame: &Frame, roots: &mut Vec<Value>) {
        if let Some(run) = &frame.glob {
            run.roots(roots);
        }
        if let Some(run) = &frame.key_search {
            run.roots(roots);
        }
        if let Some(run) = &frame.collection_join {
            run.roots(roots);
        }
        if let Some(run) = &frame.mapping_lookup {
            run.roots(roots);
        }
        if let Some(run) = &frame.analysis {
            run.roots(roots);
        }
        if let Some(run) = &frame.reflection {
            run.roots(roots);
        }
        if let Some(run) = &frame.net_run {
            run.roots(roots);
        }
        if let Some(run) = &frame.syntax_run {
            run.roots(roots);
        }
        if let Some(run) = &frame.mapping_keys {
            run.roots(roots);
        }
        if let Some(run) = &frame.lazy_collection_run {
            run.roots(roots);
        }
        if let Some(run) = &frame.int_seq_run {
            run.roots(roots);
        }
        if let Some(run) = &frame.collection_addition {
            run.roots(roots);
        }
        if let Some(run) = &frame.conversion_run {
            run.roots(roots);
        }
        if let Some(run) = &frame.collection_transform {
            run.roots(roots);
        }
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn collect_frame_roots_pending_b(frame: &Frame, roots: &mut Vec<Value>) {
        if let Some(run) = &frame.set_order {
            run.roots(roots);
        }
        if let Some(run) = &frame.set_sequence {
            run.roots(roots);
        }
        if let Some(run) = &frame.list_ops {
            run.roots(roots);
        }
        if let Some(run) = &frame.string_transform {
            run.roots(roots);
        }
        if let Some(run) = &frame.yaml_parse {
            run.roots(roots);
        }
        if let Some(run) = &frame.json_parse {
            run.roots(roots);
        }
        if let Some(run) = &frame.pcf_render {
            run.roots(roots);
        }
        if let Some(run) = &frame.deep_force {
            run.roots(roots);
        }
        if let Some(warning) = &frame.warning {
            warning.roots(roots);
        }
        if let Some(run) = &frame.equality_run {
            run.roots(roots);
        }
        if let Some(run) = &frame.type_resolution {
            run.roots(roots);
        }
        if let Some(run) = &frame.generic_default {
            run.roots(roots);
        }
        if let Some(run) = &frame.type_run {
            run.roots(roots);
        }
    }

    fn fail(&mut self, mut error: RuntimeError) {
        // Glob expansion invoked from `pkl:analyze#importGraph` runs directly
        // on the `importGraph` frame; if it fails before returning to
        // `step_analysis`, attach the analyzed `import*` source frame just like
        // `analysis_error` so diagnostics point at the offending import line.
        if error.frames.is_empty()
            && let Some(frame) = self.frames.last()
            && let Some(analysis) = &frame.analysis
            && let Some(site) = analysis.active_glob_site()
        {
            // Upstream `VmImportAnalyzer.java:127-131` omits `.withHint(...)`
            // on `invalidGlobPattern`, unlike `ImportGlobNode.java:104-108`.
            if error.kind == ErrorKind::Type && error.message.starts_with("Invalid glob pattern `")
            {
                error.hint = None;
            }
            analyze::attach_analysis_site_frame(
                &mut error,
                Some(site),
                self.program.metadata.get(frame.block),
            );
            error.unavailable_origin = true;
        }
        // Capture the original activations before catches, header relocation or
        // diagnostic filtering. A cached/rethrown cause retains its first origin.
        if error
            .foreign_exception
            .as_ref()
            .is_some_and(|cause| cause.origin.is_none())
        {
            use crate::java_exception::provenance::{ForeignActivation, ForeignOrigin};
            let mut activations: Vec<ForeignActivation> = self
                .frames
                .iter()
                .map(|frame| {
                    let metadata = self.program.metadata.get(frame.block);
                    let instruction_index = frame.pc.checked_sub(1);
                    ForeignActivation {
                        instruction_index,
                        member: metadata.map(|metadata| metadata.member.clone()),
                        source: metadata.and_then(|metadata| metadata.source.clone()),
                        instruction_span: metadata.and_then(|metadata| {
                            instruction_index
                                .and_then(|index| metadata.spans.get(index).copied().flatten())
                        }),
                        declaration_span: metadata.and_then(|metadata| metadata.declaration),
                        method_signature: metadata
                            .and_then(|metadata| metadata.method_signature.clone()),
                        active_let_frames: metadata.map_or_else(Vec::new, |metadata| {
                            metadata
                                .let_scopes
                                .iter()
                                .filter(|scope| {
                                    instruction_index
                                        .is_some_and(|index| scope.body.contains(&index))
                                })
                                .map(|scope| scope.frame.clone())
                                .collect()
                        }),
                        lambda: frame.lambda,
                        inline_constraint: metadata
                            .is_some_and(|metadata| metadata.inline_constraint),
                        anonymous_root: metadata.is_some_and(|metadata| metadata.anonymous_root),
                    }
                })
                .collect();
            activations.extend(error.frames.iter().rev().map(|frame| ForeignActivation {
                instruction_index: None,
                member: Some(frame.member.clone()),
                source: frame.source.clone(),
                instruction_span: None,
                declaration_span: Some(frame.span),
                method_signature: None,
                active_let_frames: Vec::new(),
                lambda: false,
                inline_constraint: false,
                anonymous_root: frame.anonymous,
            }));
            let origin = ForeignOrigin {
                activations,
                primary_source: self
                    .public_primary_source()
                    .or_else(|| self.context.primary_source.clone()),
                power_assertions: self.power_assertions,
                frame_transformer: self.context.frame_transformer,
                platform_metadata: self.platform_metadata.clone(),
                original_span: error.span,
                existing_guest_frames: error.frames.clone(),
            };
            Arc::make_mut(error.foreign_exception.as_mut().expect("foreign cause")).origin =
                Some(origin);
        }
        if error.kind == ErrorKind::MissingType
            && error.type_lookup_module.is_none()
            && let Some(frame) = self.frames.last()
            && let Ok(owner) = self.declaring_module(&frame.environment, false)
            && let Ok(module) = self.heap.get(owner)
            && let Some(unit) = module
                .module_unit
                .and_then(|id| self.program.units.get(id.0 as usize))
        {
            error.type_lookup_module = Some(unit.name.clone());
        }
        if error.span.is_none()
            && let Some(frame) = self.frames.last()
            && let Some(metadata) = self.program.metadata.get(frame.block)
            && let Some(parent_span) = metadata
                .spans
                .get(frame.pc.saturating_sub(1))
                .copied()
                .flatten()
            && (metadata.amendment_parent_span == Some(parent_span)
                || metadata
                    .inferred_entry_parent_spans
                    .iter()
                    .any(|&(p, _, _)| p == parent_span))
            && matches!(
                self.program.blocks[frame.block].get(frame.pc.saturating_sub(1)),
                Some(Instruction::BeginCollection { .. } | Instruction::AmendEmpty)
            )
        {
            if error.message.starts_with("Cannot instantiate") {
                // Pkl 0.33.0 (#1916): VmUtils.checkIsInstantiable falls back to the
                // caller amendment node when parentNode's source section is unavailable.
                if metadata.amendment_parent_span == Some(parent_span) {
                    error.span = metadata.member_span;
                } else if let Some(&(_, caller_span, _)) = metadata
                    .inferred_entry_parent_spans
                    .iter()
                    .find(|&&(p, _, _)| p == parent_span)
                {
                    error.span = Some(caller_span);
                }
            } else {
                error.unavailable_origin = true;
            }
        }
        let cast_boundary = self.mapping_cast_boundary(&error);
        let yaml_boundary = self.yaml_constructor_boundary(&error);
        let catch_boundary = self
            .guest_catch_boundary(&error)
            .max(cast_boundary)
            .max(yaml_boundary);
        if error.undefined_value && self.catch_force_undefined(catch_boundary) {
            return;
        }
        // Undefined() has no property receiver in VmUndefinedValueException;
        // only undefined-property failures can acquire a renderer leaf hint.
        if error.undefined_value && !error.undefined_receiverless && error.hint.is_none() {
            error.hint = self.pcf_undefined_hint();
        }
        // Logger callbacks throw outside the language exception hierarchy.
        // PklRootNode catches that foreign exception; MemberNode's override
        // attaches its header section before ordinary guest stack unwinding.
        // Truffle helper continuations (including trace forcing) are not roots.
        let callback_root = if error.frames.is_empty()
            && matches!(
                error.callback_origin(),
                Some(
                    crate::logging::CallbackOrigin::LogTransformer
                        | crate::logging::CallbackOrigin::LogDelegate
                )
            ) {
            self.frames
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, frame)| {
                    let metadata = self.program.metadata.get(frame.block)?;
                    (!metadata.inline_constraint)
                        .then_some(metadata.declaration)
                        .flatten()
                        .map(|span| (index, span))
                })
        } else {
            None
        };
        if let Some((_, span)) = callback_root {
            error.span = Some(span);
        }
        // Source absence belongs to the original throwing frame. If an
        // inferred-parent boundary replaces this error and shortens the visible
        // stack, that boundary's authored origin must remain visible.
        let unavailable_origin = error.unavailable_origin;
        if unavailable_origin {
            // Consume this origin once: cached exceptions already contain the
            // visible stack. Unwinding and inserted let frames are unaffected.
            error.unavailable_origin = false;
        }
        let unwind_start = catch_boundary.map_or(0, |index| index + 1);
        // The internal boundary retains its frame for findMember, but abandons
        // that frame's cast work, including any module/force subcontinuation.
        let cleanup_start = catch_boundary
            .filter(|index| Some(*index) == cast_boundary || Some(*index) == yaml_boundary)
            .unwrap_or(unwind_start);
        if guest_exceptions::is_guest_exception(&error) && !error.hint_from_template {
            match self.document_conversion_hint(unwind_start) {
                Ok(Some(hint)) => error.hint = Some(hint),
                Ok(None) => (),
                // Guest catch renders message only; reference-sensitive hints
                // are observed only at the uncaught diagnostic boundary.
                Err(boundary) if catch_boundary.is_none() => {
                    error.kind = boundary.kind;
                    error.message = boundary
                        .message
                        .concat(&"\nOriginal failure: ".into())
                        .concat(&error.message);
                    error.hint = None;
                    error.type_diagnostic = None;
                    error.frontend = None;
                }
                Err(_) => (),
            }
        }
        self.reset_force_marks(cleanup_start);
        self.unwind_class_init_state(cleanup_start);
        // Inferred properties read their class prototype without type checks.
        // An undefined prototype value is caught by the inference node, whose
        // authored new expression becomes the error origin. Keep all frames for
        // pending-cache cleanup even though the caught read is not diagnostic.
        let instruction = |frame: &Frame| {
            self.program
                .blocks
                .get(frame.block)
                .and_then(|code| code.get(frame.pc.saturating_sub(1)))
        };
        let diagnostic_count = if let Some((index, _)) = callback_root {
            index + 1
        } else if error.undefined_value {
            // InferParentWithinPropertyNode catches every undefined-value
            // exception from its prototype read, including Undefined().
            self.frames[unwind_start..]
                .iter()
                .rposition(|frame| {
                    matches!(instruction(frame), Some(Instruction::InferPropertyParent))
                })
                .map(|index| {
                    error = cannot_infer_parent();
                    unwind_start + index + 1
                })
                .unwrap_or(self.frames.len())
        } else {
            self.frames.len()
        };
        let diagnostic_frames = if error.cached_module_frames {
            &self.frames[..0]
        } else {
            &self.frames[..diagnostic_count]
        };
        // LetExprNode inserts one frame per call target when a body throws.
        // Unwinding replaces inner scopes with the outermost active scope,
        // including across recursive calls. Initializers and type checks are
        // outside the body range and therefore do not insert a frame.
        let logical_frames = &self.frames[..diagnostic_count];
        let mut let_frames = BTreeMap::new();
        let mut cast_let_frames: Vec<(TypeNodeId, RuntimeFrame)> = Vec::new();
        let mut cast_targets = Vec::with_capacity(self.frames.len());
        let mut logical_targets = Vec::with_capacity(self.frames.len());
        for frame in logical_frames {
            let target = if frame.return_to_type
                && self
                    .program
                    .metadata
                    .get(frame.block)
                    .is_some_and(|m| m.inline_constraint)
            {
                logical_targets.last().copied().unwrap_or(frame.block)
            } else {
                frame.block
            };
            let cast_target = if frame.return_to_type
                && self
                    .program
                    .metadata
                    .get(frame.block)
                    .is_some_and(|m| m.inline_constraint)
            {
                cast_targets.last().copied().flatten()
            } else {
                frame
                    .force
                    .as_ref()
                    .and_then(|force| force.stolen_cast.as_ref())
                    .and_then(|handler| handler.active_target())
            };
            cast_targets.push(cast_target);
            logical_targets.push(target);
        }
        // Originating error location for Pkl 0.33.0 (#1867) ObjectLiteralNode /
        // EmptyObjectLiteralNode parent-eval frame insertion (`e.getSourceSection()`).
        let error_origin_location: Option<(Option<PklString>, Span)> = if unavailable_origin {
            None
        } else if let Some(first_frame) = error.frames.first() {
            Some((
                first_frame.source.as_ref().map(|s| s.uri.clone()),
                first_frame.span,
            ))
        } else if let Some(top) = logical_frames.last()
            && let Some(metadata) = self.program.metadata.get(top.block)
        {
            error
                .span
                .or_else(|| {
                    metadata
                        .spans
                        .get(top.pc.saturating_sub(1))
                        .copied()
                        .flatten()
                })
                .map(|span| (metadata.source.as_ref().map(|s| s.uri.clone()), span))
        } else {
            None
        };
        for (index, frame) in logical_frames[unwind_start.min(logical_frames.len())..]
            .iter()
            .rev()
            .enumerate()
        {
            // A recoverable mismatch becomes VmException only at PklRootNode.
            // BytesLiteralNode converts its element mismatch before returning,
            // so an enclosing let does catch that exception, like a type cast.
            if index == 0
                && (callback_root.is_some()
                    || error.type_diagnostic.is_some()
                        && !matches!(instruction(frame), Some(Instruction::CheckByte))
                        && !self
                            .program
                            .metadata
                            .get(frame.block)
                            .is_some_and(|metadata| {
                                metadata.type_casts.contains(&frame.pc.saturating_sub(1))
                            }))
            {
                continue;
            }
            let pc = frame.pc.saturating_sub(1);
            if let Some((ref origin_uri, origin_span)) = error_origin_location
                && let Some(scope) = self
                    .program
                    .metadata
                    .get(frame.block)
                    .filter(|metadata| {
                        !metadata.inline_constraint
                            || cast_targets[logical_frames.len() - 1 - index].is_some()
                    })
                    .and_then(|metadata| {
                        metadata.amendment_parent_scopes.iter().find(|scope| {
                            if !scope.body.contains(&pc) {
                                return false;
                            }
                            let scope_uri = scope.frame.source.as_ref().map(|s| &s.uri);
                            let same_source = scope_uri == origin_uri.as_ref();
                            let contains_origin = same_source
                                && scope.frame.span.start <= origin_span.start
                                && scope.frame.span.end >= origin_span.end;
                            !contains_origin
                        })
                    })
            {
                if let Some(target) = cast_targets[logical_frames.len() - 1 - index] {
                    if !cast_let_frames.iter().any(|(old, _)| *old == target) {
                        cast_let_frames.push((target, scope.frame.clone()));
                    }
                } else {
                    let_frames
                        .entry(logical_targets[logical_frames.len() - 1 - index])
                        .or_insert_with(|| scope.frame.clone());
                }
            }
            if let Some(scope) = self
                .program
                .metadata
                .get(frame.block)
                .filter(|metadata| {
                    !metadata.inline_constraint
                        || cast_targets[logical_frames.len() - 1 - index].is_some()
                })
                .and_then(|metadata| {
                    metadata
                        .let_scopes
                        .iter()
                        .rev()
                        .find(|scope| scope.body.contains(&pc))
                })
            {
                if let Some(target) = cast_targets[logical_frames.len() - 1 - index] {
                    if let Some((_, previous)) =
                        cast_let_frames.iter_mut().find(|(old, _)| *old == target)
                    {
                        *previous = scope.frame.clone();
                    } else {
                        cast_let_frames.push((target, scope.frame.clone()));
                    }
                } else {
                    let_frames.insert(
                        logical_targets[logical_frames.len() - 1 - index],
                        scope.frame.clone(),
                    );
                }
            }
        }
        if error.kind == ErrorKind::MissingMember
            && let Some(frame) = self.frames.last()
            && let Some(
                Instruction::GetProperty { name, .. }
                | Instruction::GetAmbiguousProperty { name, .. }
                | Instruction::GetImplicitProperty(name)
                | Instruction::GetImplicitCustomProperty(name),
            ) = self
                .program
                .blocks
                .get(frame.block)
                .and_then(|code| code.get(frame.pc.saturating_sub(1)))
        {
            error.message = PklString::from("Cannot find property `")
                .concat(name)
                .concat(&"`.".into());
            error.hint = self.implicit_member_suggestions(frame, name, -1, None);
        }
        if error.kind == ErrorKind::MissingMember
            && let Some(frame) = self.frames.last()
            && let Some(
                Instruction::GetMethodProperty { name, .. }
                | Instruction::GetImplicitMethod(name)
                | Instruction::GetImplicitCustomMethod(name),
            ) = self
                .program
                .blocks
                .get(frame.block)
                .and_then(|code| code.get(frame.pc.saturating_sub(1)))
        {
            error.message = PklString::from("Cannot find method `")
                .concat(name)
                .concat(&"`.".into());
            let pc = frame.pc.saturating_sub(1);
            let metadata = self.program.metadata.get(frame.block);
            let arity = metadata
                .and_then(|metadata| metadata.method_arities.get(&pc))
                .copied()
                .unwrap_or(0);
            let comparison_lhs =
                metadata.and_then(|metadata| metadata.call_comparison_lhs.get(&pc));
            error.hint =
                self.implicit_member_suggestions(frame, name, arity as isize, comparison_lhs);
        }
        for (frame_index, frame) in diagnostic_frames
            .iter()
            .enumerate()
            .skip(unwind_start)
            .rev()
        {
            if matches!(
                instruction(frame),
                Some(Instruction::InvokeAmendedParent | Instruction::ContinueFunctionAmendment)
            ) && let Some(owner) = frame.function_owner
                && let Ok(object) = self.heap.get(owner)
                && let Some(origin) = object
                    .amendment()
                    .and_then(|amendment| amendment.origin.clone())
            {
                error.frames.push(origin);
            }
            if let Some(metadata) = self.program.metadata.get(frame.block)
                && let Some(span) = callback_root
                    .as_ref()
                    .filter(|(index, _)| *index == frame_index)
                    .map(|(_, span)| span)
                    .or_else(|| {
                        metadata
                            .spans
                            .get(frame.pc.saturating_sub(1))
                            .and_then(Option::as_ref)
                    })
            {
                let reading_amendment_super = frame_index + 1 < diagnostic_frames.len()
                    && metadata.amendment_parent_span == Some(*span)
                    && matches!(
                        instruction(frame),
                        Some(Instruction::GetSuperMember(_) | Instruction::GetConstSuperMember(_))
                    );
                // Both BytesLiteralNode and LetExprNode insert a frame under
                // the same call target; the enclosing let replaces the byte
                // argument's insertion while retaining the UInt8 type frame.
                let replaced_byte_argument =
                    matches!(instruction(frame), Some(Instruction::CheckByte))
                        && (let_frames.contains_key(&logical_targets[frame_index])
                            || cast_targets[frame_index].is_some_and(|target| {
                                cast_let_frames.iter().any(|(old, _)| *old == target)
                            }));
                if metadata.module_receiver_input.is_some()
                    && metadata
                        .source
                        .as_ref()
                        .is_some_and(|s| s.uri == "repl:text")
                {
                    error.from_expression_input = true;
                }
                if (!frame.hides_callsite()
                    || callback_root.is_some_and(|(index, _)| index == frame_index))
                    && !diagnostic_frames
                        .get(frame_index + 1)
                        .is_some_and(|child| self.object_method_signature_frame(child))
                    && !reading_amendment_super
                    && !replaced_byte_argument
                    && !(unavailable_origin && frame_index + 1 == self.frames.len())
                {
                    let method_arg_inferred = !error.frames.is_empty()
                        && matches!(
                            instruction(frame),
                            Some(Instruction::InferMethodArgumentParent(_))
                        );
                    let inferred_object_span = metadata
                        .inferred_entry_parent_spans
                        .iter()
                        .find(|&&(p, _, _)| p == *span)
                        .map(|&(_, object_span, empty)| (object_span, empty));
                    let method_arg_empty =
                        method_arg_inferred && inferred_object_span.is_some_and(|(_, e)| e);
                    let mut displayed = RuntimeFrame {
                        anonymous: if method_arg_empty {
                            true
                        } else {
                            metadata.anonymous_root
                        },
                        source: metadata.source.clone(),
                        span: if error.frames.is_empty() {
                            error.span.unwrap_or(*span)
                        } else if method_arg_inferred
                            && let Some((object_span, _)) = inferred_object_span
                        {
                            object_span
                        } else {
                            frame
                                .type_resolution
                                .as_ref()
                                .map_or(*span, |run| run.span(&self.program))
                        },
                        member: if method_arg_empty {
                            "<unknown>".into()
                        } else {
                            frame.diagnostic_member.clone().unwrap_or_else(|| {
                                if method_arg_inferred
                                    && metadata.member.is_empty()
                                    && metadata
                                        .source
                                        .as_ref()
                                        .is_some_and(|s| s.uri == "repl:text")
                                {
                                    "repl:text".into()
                                } else {
                                    metadata.member.clone()
                                }
                            })
                        },
                    };
                    // Only the inline constraint body executed by the nearest
                    // Protobuf alternative shares the renderer's logical root.
                    // Ordinary checks and called functions retain their roots.
                    if frame.return_to_type
                        && metadata.inline_constraint
                        && metadata.constraint_root.is_none()
                        && let Some(renderer) = diagnostic_frames[..frame_index]
                            .iter()
                            .rev()
                            .find(|parent| parent.type_run.is_some())
                            .filter(|parent| {
                                parent
                                    .type_run
                                    .as_ref()
                                    .is_some_and(|run| run.is_protobuf_alternative())
                            })
                            .and_then(|parent| self.program.metadata.get(parent.block))
                    {
                        displayed = self.protobuf_type_origin(displayed, renderer);
                    }
                    if matches!(instruction(frame), Some(Instruction::CheckByte))
                        && let Some(target) = cast_targets[frame_index]
                    {
                        if let Err(invalid) = error.insert_cast_frame(target, displayed) {
                            error = invalid;
                        }
                    } else {
                        error.frames.push(displayed);
                    }
                }
                // Object-local checks run inside LocalTypedPropertyNode.
                // Module/class declarations use a separate PropertyTypeNode
                // call even when local, adding the authored value frame.
                if frame.force.is_some()
                    && !metadata.inline_property_typecheck
                    && metadata.property_typecheck == Some(frame.pc.saturating_sub(1))
                    && matches!(
                        self.program.blocks[frame.block].get(frame.pc.saturating_sub(1)),
                        Some(Instruction::CheckType(_))
                    )
                    && let Some(value_span) = metadata.value_span
                {
                    let value_frame = RuntimeFrame {
                        anonymous: false,
                        source: metadata.source.clone(),
                        span: value_span,
                        member: metadata.member.clone(),
                    };
                    // For parse-time constant members, VmUtils.doReadMember calls
                    // VmUtils.insertStackFrame(member, propertyTypeNodeCallTarget, e),
                    // overwriting any TypeAliasTypeNode inserted frame on that same
                    // PropertyTypeNode CallTarget (Pkl 0.33.0 #1914).
                    if metadata.constant_body
                        && error.frames.len() >= 2
                        && let Some(last) = error.frames.last_mut()
                        && last.source == metadata.source
                        && last.member == metadata.member
                        && last.span == *span
                    {
                        *last = value_frame;
                    } else {
                        error.frames.push(value_frame);
                    }
                }
            }
            if let Some(run) = &frame.type_run {
                error
                    .frames
                    .extend(run.type_arg_frames.iter().rev().cloned());
                error.frames.extend(run.fatal_value_frames().cloned());
            }
            if let Some(target) = cast_targets[frame_index]
                && let Some(index) = cast_let_frames.iter().position(|(old, _)| *old == target)
            {
                let (_, inserted) = cast_let_frames.remove(index);
                if let Err(invalid) = error.insert_cast_frame(target, inserted) {
                    error = invalid;
                }
            }
            // A slot-writing constraint has its own shared Java call target.
            // Mapping cast catches unwind it before an outer invocation of the
            // same root catches the exception. Reserve its first stack position
            // even when this invocation has no active let body; a later LetExpr
            // insertion belongs to that first occurrence, not the outer frame.
            let constraint_target = self
                .program
                .metadata
                .get(frame.block)
                .filter(|metadata| metadata.constraint_root.is_some())
                .and(frame.environment.executable_owner)
                .map(TypeNodeId);
            if let Some(target) = constraint_target {
                error.reserve_cast_target(target);
            }
            if let Some(inserted) = let_frames.remove(&logical_targets[frame_index]) {
                if let Some(target) = constraint_target {
                    if let Err(invalid) = error.insert_cast_frame(target, inserted) {
                        error = invalid;
                    }
                } else {
                    error.frames.push(inserted);
                }
            }
            if frame.return_to_type
                && let Some(span) = self
                    .program
                    .metadata
                    .get(frame.block)
                    .and_then(|m| m.constraint_root)
                && let Some(caller) = frame_index
                    .checked_sub(1)
                    .and_then(|index| self.frames.get(index))
                && let Some(run) = &caller.type_run
            {
                error.frames.push(RuntimeFrame {
                    anonymous: false,
                    source: None,
                    span,
                    member: run.member.clone(),
                });
            }
        }
        if error.cached_module_frames {
            // Java rethrows the cached exception without recapturing its stack,
            // but active LetExpr catches still mutate the same insertion map.
            for (target, inserted) in cast_let_frames {
                if let Err(invalid) = error.insert_cast_frame(target, inserted) {
                    error = invalid;
                }
            }
        }
        // Callback failures expose callers in suspended contexts without
        // unwinding those contexts or changing their force/cache ownership.
        if !error.cached_module_frames && catch_boundary.is_none() {
            for context in self.suspended.iter().rev() {
                error
                    .frames
                    .extend(context.diagnostic_callers.iter().cloned());
            }
        }
        if error.span.is_none() {
            error.span = error.frames.first().map(|frame| frame.span);
        }
        for frame in &self.frames[cleanup_start..] {
            if let Some(force) = &frame.force
                && let Some(key) = &force.cache
                && !self
                    .suspended
                    .iter()
                    .flat_map(|context| &context.frames)
                    .chain(self.frames[..cleanup_start].iter())
                    .any(|frame| {
                        frame.force.as_ref().is_some_and(|other| {
                            other.receiver == force.receiver && other.cache.as_ref() == Some(key)
                        })
                    })
                && let Ok(object) = self.heap.get_mut(force.receiver)
            {
                // VmUtils.doReadMember and ReadLocalPropertyNode publish only successful
                // return values. A failed attempt must be retryable in this evaluator.
                object.cache_clear_evaluating(key);
            }
        }
        // Truffle retains the same source/initialization exception in every
        // module-cache alias. Its lazy stack keeps unwinding across guest catches;
        // the first uncaught rendering freezes the completed stack.
        if error.module_failure_id.is_some() {
            if !error.cached_module_frames {
                error.cached_module_frames = catch_boundary.is_none();
            }
            // A rethrow may replace an insertion on an already captured cast
            // target. Propagate that mutation to every alias without recapturing
            // caller frames or changing the exception's failure identity.
            if let Some(key) = &error.module_failure_id {
                for cached in self
                    .modules_original
                    .values_mut()
                    .chain(self.modules_resolved.values_mut())
                {
                    if matches!(cached, modules::CachedModule::Failed(previous) if previous.module_failure_id.as_ref() == Some(key))
                    {
                        *cached = modules::CachedModule::Failed(error.clone());
                    }
                }
                if self.modules_stdlib.values().any(|cached| {
                    matches!(cached, modules::CachedModule::Failed(previous) if previous.module_failure_id.as_ref() == Some(key))
                }) {
                    for cached in Arc::make_mut(&mut self.modules_stdlib).values_mut() {
                        if matches!(cached, modules::CachedModule::Failed(previous) if previous.module_failure_id.as_ref() == Some(key))
                        {
                            *cached = modules::CachedModule::Failed(error.clone());
                        }
                    }
                }
            }
        }
        let is_abort_unwind = matches!(
            error.kind,
            ErrorKind::Cancelled | ErrorKind::Timeout | ErrorKind::Closed
        );
        let mut failed_uncached = Vec::new();
        for frame in &self.frames[cleanup_start..] {
            if let Some(receiver) = frame.module_receiver
                && self
                    .heap
                    .get(receiver)
                    .is_ok_and(|module| module.module_initializing())
                && let Some(unit) = self
                    .program
                    .metadata
                    .get(frame.block)
                    .and_then(|metadata| metadata.unit)
                    .and_then(|unit| self.program.units.get(unit.0 as usize))
                && unit.entry == frame.block
                && let Some(identity) = &unit.identity
            {
                if is_abort_unwind {
                    if let Some(key) = unit.singleton_cache_key() {
                        Arc::make_mut(&mut self.modules_stdlib).remove(PklString::from(key));
                    } else {
                        self.modules_original.remove(&identity.original_uri);
                        self.modules_resolved.remove(&identity.resolved_uri);
                        self.cached_module_uris.remove(&identity.original_uri);
                        self.cached_module_uris.remove(&identity.resolved_uri);
                        self.uncached_module_uris.retain(|(orig, res)| {
                            orig != &identity.original_uri && res != &identity.resolved_uri
                        });
                        self.last_warm_module = None;
                    }
                } else {
                    if error.module_failure_id.is_none() {
                        error.module_failure_id = Some(modules::next_failure_id());
                        error.cached_module_frames = catch_boundary.is_none();
                    }
                    if let Some(key) = unit.singleton_cache_key() {
                        Arc::make_mut(&mut self.modules_stdlib)
                            .insert(key.into(), modules::CachedModule::Failed(error.clone()));
                    } else {
                        self.modules_original.insert(
                            identity.original_uri.clone(),
                            modules::CachedModule::Failed(error.clone()),
                        );
                        self.last_warm_module = None;
                        self.modules_resolved.insert(
                            identity.resolved_uri.clone(),
                            modules::CachedModule::Failed(error.clone()),
                        );
                    }
                }
            }
            if let Some(run) = &frame.module_load
                && run.initializing
                && let Some(resolved) = &run.resolved
            {
                if is_abort_unwind {
                    if run.is_singleton() {
                        Arc::make_mut(&mut self.modules_stdlib).remove(&resolved.original_uri);
                    } else {
                        self.modules_original.remove(&resolved.original_uri);
                        self.modules_resolved.remove(&resolved.resolved_uri);
                        self.cached_module_uris.remove(&resolved.original_uri);
                        self.cached_module_uris.remove(&resolved.resolved_uri);
                        self.uncached_module_uris.retain(|(orig, res)| {
                            orig != &resolved.original_uri && res != &resolved.resolved_uri
                        });
                        self.last_warm_module = None;
                    }
                } else {
                    if error.module_failure_id.is_none() {
                        error.module_failure_id = Some(modules::next_failure_id());
                        error.cached_module_frames = catch_boundary.is_none();
                    }
                    if run.is_singleton() {
                        Arc::make_mut(&mut self.modules_stdlib).insert(
                            resolved.original_uri.clone(),
                            modules::CachedModule::Failed(error.clone()),
                        );
                    } else {
                        self.modules_original.insert(
                            resolved.original_uri.clone(),
                            modules::CachedModule::Failed(error.clone()),
                        );
                        self.last_warm_module = None;
                        self.modules_resolved.insert(
                            resolved.resolved_uri.clone(),
                            modules::CachedModule::Failed(error.clone()),
                        );
                        if !run.cached {
                            failed_uncached.push((
                                resolved.original_uri.clone(),
                                resolved.resolved_uri.clone(),
                            ));
                        }
                    }
                }
            }
        }
        let mut pending_benchmark_restores = Vec::new();
        let mut aborted_aliases = Vec::new();
        for frame in &mut self.frames[cleanup_start..] {
            if let Some(restore) = frame.benchmark_restore.take() {
                pending_benchmark_restores.push(restore);
            }
            if is_abort_unwind && let Some(decl) = frame.initializing_alias.take() {
                aborted_aliases.push(decl);
            }
        }
        for restore in pending_benchmark_restores.into_iter().rev() {
            self.apply_output_benchmark_restore(*restore);
        }
        if is_abort_unwind {
            let heap = &self.heap;
            let needs_prune = !aborted_aliases.is_empty()
                || self.alias_singletons.values().any(|alias_id| {
                    !heap.get(*alias_id).ok().is_some_and(|obj| {
                        obj.type_alias_initialized() || !obj.annotations().is_empty()
                    })
                });
            if needs_prune {
                let before_aliases = self.alias_singletons.len();
                let aliases = Arc::make_mut(&mut self.alias_singletons);
                for decl in aborted_aliases {
                    aliases.remove(&decl);
                }
                aliases.retain(|_, alias_id| {
                    heap.get(*alias_id).ok().is_some_and(|obj| {
                        obj.type_alias_initialized() || !obj.annotations().is_empty()
                    })
                });
                if aliases.len() != before_aliases {
                    self.declaration_roots_dirty = true;
                }
            }
        }
        for (orig, res) in failed_uncached {
            self.record_uncached_module_uris(&orig, &res);
        }
        if let Some(index) = catch_boundary.filter(|index| Some(*index) == yaml_boundary) {
            self.catch_yaml_constructor(index, error);
            self.recompute_active_type_trackers();
        } else if let Some(index) = catch_boundary.filter(|index| Some(*index) == cast_boundary) {
            self.catch_mapping_cast(index, error);
            self.recompute_active_type_trackers();
        } else if let Some(index) = catch_boundary {
            let value = self.render_caught_exception(&error);
            let handler = self.frames[index]
                .guest_catch
                .take()
                .expect("catch boundary");
            self.frames.truncate(index + 1);
            self.stack.truncate(handler.stack);
            self.stack.push(Value::String(value));
            self.recompute_active_type_trackers();
            self.state = State::Running;
        } else {
            self.frames.clear();
            self.recompute_active_type_trackers();
            self.stack.clear();
            self.inputs.clear();
            self.finish_error(error);
        }
    }

    fn finish_top(&mut self) -> Result<(), RuntimeError> {
        let value = self.pop()?;
        if !self.stack.is_empty() {
            return Err(invalid("unbalanced top-level stack"));
        }
        self.inputs.clear();
        self.state = State::Finished(Ok(value));
        Ok(())
    }

    fn pop(&mut self) -> Result<Value, RuntimeError> {
        let base = self.frames.last().map_or(0, |frame| frame.base);
        if self.stack.len() <= base {
            return Err(invalid("operand stack underflow"));
        }
        self.stack
            .pop()
            .ok_or_else(|| invalid("operand stack underflow"))
    }

    fn scope(&self, depth: usize) -> Result<Scope, RuntimeError> {
        self.frames
            .last()
            .and_then(|frame| frame.environment.scopes.get(depth))
            .copied()
            .ok_or_else(|| invalid("invalid object scope"))
    }

    fn this_receiver(&self) -> Result<Value, RuntimeError> {
        match self
            .frames
            .last()
            .and_then(|frame| frame.environment.this_value.clone())
        {
            Some(receiver) => Ok(receiver),
            None => Ok(Value::Object(self.scope(0)?.receiver)),
        }
    }

    fn force(
        &mut self,
        receiver: ObjectId,
        initial_owner: ObjectId,
        name: PklString,
        local: bool,
        memoize: bool,
        method: bool,
    ) -> Result<(), RuntimeError> {
        self.force_key(receiver, initial_owner, name, local, memoize, method, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn force_key(
        &mut self,
        receiver: ObjectId,
        initial_owner: ObjectId,
        name: PklString,
        local: bool,
        memoize: bool,
        method: bool,
        entry: bool,
    ) -> Result<(), RuntimeError> {
        self.force_key_mode(
            receiver,
            initial_owner,
            name,
            local,
            memoize,
            method,
            entry,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn force_key_mode(
        &mut self,
        receiver: ObjectId,
        initial_owner: ObjectId,
        name: PklString,
        local: bool,
        memoize: bool,
        method: bool,
        entry: bool,
        predicate: bool,
    ) -> Result<(), RuntimeError> {
        self.force_key_mode_prepared(
            receiver,
            initial_owner,
            name,
            local,
            memoize,
            method,
            entry,
            predicate,
            false,
            None,
        )
    }

    /// Publish a completed owner result without enlarging the ordinary VM
    /// instruction dispatch stack frame with the rare receiver-copy payload.
    #[inline(never)]
    fn publish_const_receiver(&mut self, value: &Value) -> Result<bool, RuntimeError> {
        let copy = self
            .frames
            .last_mut()
            .and_then(|frame| frame.force.as_mut())
            .and_then(|force| force.const_receiver.take());
        let Some(copy) = copy else {
            return Ok(false);
        };
        let (receiver, key) = *copy;
        self.complete_cache(receiver, key, value.clone())?;
        self.stack.push(value.clone());
        self.frames.last_mut().expect("active frame").pc -= 1;
        Ok(true)
    }

    // Keep the rare const forwarding locals out of the ordinary member-force
    // stack frame: deep source recovery is required to fit a 256 KiB stack.
    #[inline(never)]
    fn force_const_owner(
        &mut self,
        receiver: ObjectId,
        owner: ObjectId,
        name: PklString,
        key: CacheKey,
        member: Member,
        predicate: bool,
    ) -> Result<(), RuntimeError> {
        let previous_frames = self.frames.len();
        self.force_key_mode_prepared(
            owner,
            owner,
            name,
            false,
            true,
            false,
            false,
            predicate,
            true,
            Some(member),
        )?;
        if self.frames.len() == previous_frames {
            let value = self
                .stack
                .last()
                .cloned()
                .ok_or_else(|| invalid("missing const owner value"))?;
            self.complete_cache(receiver, key, value)?;
        } else {
            let force = self
                .frames
                .last_mut()
                .and_then(|frame| frame.force.as_mut())
                .ok_or_else(|| invalid("missing const owner force"))?;
            // The owner is the sole pending cache attempt. In particular,
            // failure/cancellation must not poison a child's cache, and a
            // reentrant callback must still use the shared owner attempt.
            force.const_receiver = Some(Box::new((receiver, key)));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn force_key_mode_prepared(
        &mut self,
        receiver: ObjectId,
        initial_owner: ObjectId,
        name: PklString,
        local: bool,
        memoize: bool,
        method: bool,
        entry: bool,
        predicate: bool,
        hash_prepared: bool,
        resolved_member: Option<Member>,
    ) -> Result<(), RuntimeError> {
        self.force_key_mode_probe(
            receiver,
            initial_owner,
            name,
            local,
            memoize,
            method,
            entry,
            predicate,
            hash_prepared,
            resolved_member,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn force_key_probe(
        &mut self,
        receiver: ObjectId,
        owner: ObjectId,
        name: PklString,
        memoize: bool,
        probe: Value,
    ) -> Result<(), RuntimeError> {
        self.force_key_mode_probe(
            receiver,
            owner,
            name,
            false,
            memoize,
            false,
            true,
            false,
            false,
            None,
            Some(probe),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn force_key_mode_probe(
        &mut self,
        receiver: ObjectId,
        initial_owner: ObjectId,
        name: PklString,
        local: bool,
        memoize: bool,
        method: bool,
        entry: bool,
        predicate: bool,
        hash_prepared: bool,
        resolved_member: Option<Member>,
        entry_probe: Option<Value>,
    ) -> Result<(), RuntimeError> {
        self.force_key_mode_value(
            receiver,
            initial_owner,
            name,
            local,
            memoize,
            method,
            entry,
            predicate,
            hash_prepared,
            resolved_member,
            entry_probe,
            None,
        )
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    #[allow(clippy::too_many_arguments)]
    fn force_entry_fast_and_probe(
        &mut self,
        receiver: ObjectId,
        initial_owner: ObjectId,
        name: &PklString,
        local: bool,
        memoize: bool,
        method: bool,
        entry: bool,
        predicate: bool,
        hash_prepared: bool,
        entry_probe: Option<Value>,
    ) -> Result<Option<Option<Value>>, RuntimeError> {
        if entry && !method && !local {
            let recv_obj = self.heap.get(receiver)?;
            if recv_obj.collection_kind == CollectionKind::Map {
                if let Some(slot) = collections::parse_entry_slot(name)
                    && let Some(e) = recv_obj.map_index().entry(slot)
                {
                    self.stack.push(e.value.clone());
                    return Ok(None);
                }
            } else if let Some(elems) = &recv_obj.list_elements {
                let idx = if let Some(Value::Int(index)) = &entry_probe {
                    usize::try_from(index.get()).ok()
                } else {
                    collections::parse_entry_slot(name)
                };
                if let Some(idx) = idx
                    && let Some(val) = elems.get(idx)
                {
                    self.stack.push(val.clone());
                    return Ok(None);
                }
            }
        }
        let entry_probe = if entry && entry_probe.is_none() {
            collections::cache_entry_key(
                &self.heap,
                initial_owner,
                &CacheKey {
                    entry,
                    owner: local.then_some(initial_owner),
                    name: name.clone(),
                    method,
                },
            )?
        } else {
            entry_probe
        };
        if !hash_prepared
            && entry_probe.is_some()
            && self.prepare_cache_read(
                receiver,
                initial_owner,
                name.clone(),
                local,
                memoize,
                method,
                entry,
                predicate,
                entry_probe.clone(),
            )?
        {
            return Ok(None);
        }
        Ok(Some(entry_probe))
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    #[allow(clippy::too_many_arguments)]
    fn force_find_member(
        &mut self,
        receiver: ObjectId,
        initial_owner: ObjectId,
        name: &PklString,
        local: bool,
        method: bool,
        entry: bool,
    ) -> Result<Option<(ObjectId, Member)>, RuntimeError> {
        let mut owner = initial_owner;
        // Fast 2-hop lookup avoids initializing `SmallObjectIdSet` for >95% of accesses.
        let obj0 = self.heap.get(owner)?;
        if let Some(member) = obj0.members.iter().find(|member| {
            member.name == *name
                && member.local == local
                && member.method == method
                && member.entry == entry
        }) {
            return Ok(Some((owner, member.clone())));
        }
        if local {
            return Err(RuntimeError::new(
                ErrorKind::MissingMember,
                PklString::from("missing local member ")
                    .concat(name)
                    .concat(&"".into()),
            ));
        }
        if let Some(parent1) = obj0.parent {
            if parent1 == owner {
                return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
            }
            owner = parent1;
            let obj1 = self.heap.get(owner)?;
            if let Some(member) = obj1.members.iter().find(|member| {
                member.name == *name
                    && !member.local
                    && member.method == method
                    && member.entry == entry
            }) {
                return Ok(Some((owner, member.clone())));
            }
            match self.resolve_member_slow(receiver, initial_owner, owner, name, method, entry)? {
                SlowMemberResolution::Found {
                    owner: resolved_owner,
                    member,
                } => Ok(Some((resolved_owner, member))),
                SlowMemberResolution::Pushed => Ok(None),
            }
        } else {
            // Hop 0 had no parent.
            match self.resolve_member_slow(
                receiver,
                initial_owner,
                initial_owner,
                name,
                method,
                entry,
            )? {
                SlowMemberResolution::Found {
                    owner: resolved_owner,
                    member,
                } => Ok(Some((resolved_owner, member))),
                SlowMemberResolution::Pushed => Ok(None),
            }
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    #[allow(clippy::too_many_arguments)]
    fn force_prepare_and_maybe_sync(
        &mut self,
        receiver: ObjectId,
        owner: ObjectId,
        name: PklString,
        local: bool,
        memoize: bool,
        method: bool,
        entry: bool,
        predicate: bool,
        key: CacheKey,
        member: Member,
        entry_probe: Option<Value>,
        stolen_value: Option<Value>,
    ) -> Result<(), RuntimeError> {
        let mut collection_casts = Vec::new();
        let mut constant_value = stolen_value.clone();
        if stolen_value.is_some() {
            // getCachedValue already selected this exact parent value. An empty
            // wrapper applies only its own cast and never relooks up/reexecutes it.
            collection_casts.extend(self.heap.get(receiver)?.collection_cast().cloned());
        } else if memoize && entry && !local && !method && !predicate {
            constant_value = self.force_collect_entry_casts(
                receiver,
                owner,
                &key,
                entry_probe.as_ref(),
                &mut collection_casts,
            )?;
        }
        if constant_value.is_none() {
            let owner_obj = self.heap.get(owner)?;
            if !owner_obj.member_values.is_empty() {
                constant_value = owner_obj
                    .member_values
                    .get(&CacheKey {
                        owner: None,
                        name: name.clone(),
                        method,
                        entry,
                    })
                    .cloned();
            }
        }
        let owner_object = self.heap.get(owner)?;
        let owner_is_dynamic = !owner_object.is_module
            && owner_object.reference().is_none()
            && owner_object.pair().is_none()
            && owner_object.collection_kind == crate::heap::CollectionKind::Dynamic
            && !collections::is_typed_class(&self.heap, owner)?;
        let is_constant_member = constant_value.is_some()
            || self
                .program
                .metadata
                .get(member.code)
                .is_some_and(|metadata| metadata.constant_member);
        // Java `TypeCheckedPropertyNode` (`@Specialization eval(VirtualFrame, VmDynamic)`)
        // and `VmClass.getTypedToDynamicMembers()` (`UntypedObjectMemberNode`) skip
        // inherited property type checks when `owner` is a `VmDynamic`, while
        // `VmUtils.doReadMember` still checks `ConstantNode` properties against
        // `Dynamic.default: (unknown) -> Any`.
        let skip_dynamic_property_typecheck = owner_is_dynamic && !is_constant_member;
        let implicit_default_type =
            if !skip_dynamic_property_typecheck && !local && !method && !entry && name == "default"
            {
                self.object_default_type(receiver)?
            } else {
                None
            };
        if let Some(value) = &constant_value {
            if collection_casts.is_empty() && implicit_default_type.is_none() {
                if memoize {
                    self.complete_cache_probe(receiver, key, value.clone(), entry_probe.clone())?;
                }
                self.stack.push(value.clone());
                return Ok(());
            }
        } else if self.program.blocks.get(member.code).is_none() {
            return Err(invalid("invalid member block"));
        }
        if self.frames.len() >= 4096 {
            return Err(RuntimeError::new(
                ErrorKind::Cycle,
                "experiment frame limit exceeded",
            ));
        }
        let inherited_owner = if stolen_value.is_none()
            && !skip_dynamic_property_typecheck
            && !local
            && !method
            && member.ty.is_none()
            && self.heap.get(owner)?.mirror().is_none()
        {
            self.force_find_inherited_owner(owner, &name, entry)?
        } else {
            None
        };
        let sync_probe = !memoize
            || match &entry_probe {
                Some(Value::Object(_)) => false,
                Some(_) => true,
                None => !key.entry || key.owner.is_some(),
            };
        if constant_value.is_none()
            && stolen_value.is_none()
            && sync_probe
            && self.active_type_trackers == 0
            && !method
            && implicit_default_type.is_none()
            && self.frames.last().is_none_or(|f| f.equality_run.is_none())
            && (!memoize
                || self.heap.get(receiver).ok().is_some_and(|recv_obj| {
                    recv_obj.cache_index.len() == recv_obj.cache_slots.len()
                        && recv_obj.cache_index.can_fast_append_no_rehash()
                }))
            && let Some(value) = self.try_eval_trivial_member_sync(
                receiver,
                owner,
                &member,
                memoize,
                inherited_owner,
                &collection_casts,
            )
        {
            self.member_evaluations += 1;
            if memoize {
                self.complete_cache_probe(receiver, key, value.clone(), entry_probe)?;
            }
            if let Some(caller) = self.frames.last_mut() {
                caller.callsite_hidden = false;
            }
            self.stack.push(value);
            return Ok(());
        }
        self.force_push_frame(
            receiver,
            owner,
            name,
            memoize,
            method,
            entry,
            key,
            member,
            entry_probe,
            stolen_value.is_some(),
            constant_value,
            collection_casts,
            inherited_owner,
            implicit_default_type,
        )
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn force_key_mode_value(
        &mut self,
        receiver: ObjectId,
        initial_owner: ObjectId,
        name: PklString,
        local: bool,
        mut memoize: bool,
        method: bool,
        entry: bool,
        predicate: bool,
        hash_prepared: bool,
        resolved_member: Option<Member>,
        entry_probe: Option<Value>,
        stolen_value: Option<Value>,
    ) -> Result<(), RuntimeError> {
        let entry_probe = if entry || entry_probe.is_some() {
            let Some(probe) = self.force_entry_fast_and_probe(
                receiver,
                initial_owner,
                &name,
                local,
                memoize,
                method,
                entry,
                predicate,
                hash_prepared,
                entry_probe,
            )?
            else {
                return Ok(());
            };
            probe
        } else {
            None
        };
        let key = CacheKey {
            entry,
            owner: local.then_some(initial_owner),
            name: name.clone(),
            method,
        };
        let mut cache_evaluating = false;
        let mut checked_cache_evaluating = false;
        if memoize && !entry {
            let receiver_obj = self.heap.get(receiver)?;
            let receiver_kind = receiver_obj.collection_kind;
            checked_cache_evaluating = true;
            if !receiver_obj.cache_is_empty() {
                match receiver_obj.cache_get(&key) {
                    Some(CacheEntry::Completed(value)) => {
                        self.stack.push(value.clone());
                        return Ok(());
                    }
                    Some(CacheEntry::Evaluating) => {
                        cache_evaluating = true;
                    }
                    None => {}
                }
            }
            if !local
                && !method
                && matches!(
                    receiver_kind,
                    crate::heap::CollectionKind::Listing | crate::heap::CollectionKind::Mapping
                )
                && self.steal_collection_property(receiver, &name)?
            {
                return Ok(());
            }
        }
        let (owner, member) = if let Some(member) = resolved_member {
            (initial_owner, member)
        } else {
            let Some(found) =
                self.force_find_member(receiver, initial_owner, &name, local, method, entry)?
            else {
                return Ok(());
            };
            found
        };
        // VmUtils.doReadMember acquires inherited const properties from their
        // prototype owner, including the owner's type check. Local properties
        // and uncached super-property reads have separate upstream semantics.
        if memoize && !local && !method && !entry && member.constant && owner != receiver {
            return self.force_const_owner(receiver, owner, name, key, member, predicate);
        }
        if self.force_check_active_and_cycle(
            receiver,
            owner,
            &name,
            local,
            &mut memoize,
            method,
            entry,
            &key,
            &member,
            stolen_value.is_some(),
            checked_cache_evaluating,
            cache_evaluating,
        )? {
            return Ok(());
        }
        self.force_prepare_and_maybe_sync(
            receiver,
            owner,
            name,
            local,
            memoize,
            method,
            entry,
            predicate,
            key,
            member,
            entry_probe,
            stolen_value,
        )
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn force_check_active_and_cycle(
        &mut self,
        receiver: ObjectId,
        owner: ObjectId,
        name: &PklString,
        local: bool,
        memoize: &mut bool,
        method: bool,
        entry: bool,
        key: &CacheKey,
        member: &Member,
        has_stolen_value: bool,
        checked_cache_evaluating: bool,
        cache_evaluating: bool,
    ) -> Result<bool, RuntimeError> {
        let same_attempt = |frame: &Frame| {
            frame.force.as_ref().is_some_and(|force| {
                force.entry == entry
                    && force.receiver == receiver
                    && force.owner == owner
                    && force.name == *name
                    && force.method == method
            })
        };
        let same_attempt_count = self.frames.iter().filter(|f| same_attempt(f)).count();
        let active_here = same_attempt_count > 0;
        let suspended_attempt = self
            .suspended
            .iter()
            .flat_map(|context| &context.frames)
            .any(|f| same_attempt(f));
        let active = active_here || suspended_attempt;
        let callback_attempt = !active_here && suspended_attempt;
        if active
            && let Some(Instruction::BeginClass { template, .. }) = self
                .program
                .blocks
                .get(member.code)
                .and_then(|block| block.first())
            && let Some(id) = self.class_singletons.get(template).copied()
        {
            self.stack.push(Value::Class(id));
            return Ok(true);
        }
        if active
            && let Some(Instruction::BeginTypeAlias { declaration, .. }) = self
                .program
                .blocks
                .get(member.code)
                .and_then(|block| block.first())
            && let Some(id) = self.alias_singletons.get(declaration).copied()
        {
            self.stack.push(Value::TypeAlias(id));
            return Ok(true);
        }
        if active_here
            && local
            && member.ty.is_none()
            && matches!(
                self.program.blocks.get(member.code).map(Vec::as_slice),
                Some(
                    [Instruction::ImportModule(_), Instruction::Return]
                        | [
                            Instruction::ImportModule(_),
                            Instruction::Observe(_),
                            Instruction::Return,
                        ]
                )
            )
            && let Some(id) = self.active_cached_import_receiver(receiver, owner, name)
        {
            self.stack.push(Value::Object(id));
            return Ok(true);
        }
        let direct_force_read = self
            .frames
            .last()
            .and_then(|frame| frame.deep_force.as_ref())
            .is_some_and(|run| run.reads(receiver, owner, name, entry));
        let reentrant_force_read = self.heap.get(receiver)?.forced && same_attempt_count <= 1;
        if *memoize
            && !has_stolen_value
            && !direct_force_read
            && !reentrant_force_read
            && !callback_attempt
            && if checked_cache_evaluating {
                cache_evaluating
            } else {
                matches!(
                    self.heap.get(receiver)?.cache_get(key),
                    Some(CacheEntry::Evaluating)
                )
            }
        {
            return Err(RuntimeError::new(
                ErrorKind::Cycle,
                "A stack overflow occurred.",
            ));
        }
        if local
            && self
                .program
                .metadata
                .get(member.code)
                .is_some_and(|metadata| metadata.constant_member)
        {
            *memoize = false;
        }
        if !has_stolen_value
            && active
            && !direct_force_read
            && !reentrant_force_read
            && !callback_attempt
        {
            return Err(RuntimeError::new(
                ErrorKind::Cycle,
                "A stack overflow occurred.",
            ));
        }
        Ok(false)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn force_collect_entry_casts(
        &mut self,
        receiver: ObjectId,
        owner: ObjectId,
        key: &CacheKey,
        entry_probe: Option<&Value>,
        collection_casts: &mut Vec<crate::heap::CollectionCast>,
    ) -> Result<Option<Value>, RuntimeError> {
        let mut current = receiver;
        let mut cached = None;
        loop {
            let object = self.heap.get(current)?;
            if current != receiver
                && let Some(value) = self.cached_slot_probe(current, key, entry_probe)?
            {
                cached = Some(value);
                break;
            }
            if let Some(cast) = object.collection_cast() {
                collection_casts.push(cast.clone());
            }
            if current == owner {
                break;
            }
            let Some(parent) = object.parent else {
                break;
            };
            if !object.members.is_empty() {
                // Amendments change the receiver. Cached ancestor values cannot be reused.
                current = parent;
                while current != owner {
                    let object = self.heap.get(current)?;
                    if let Some(cast) = object.collection_cast() {
                        collection_casts.push(cast.clone());
                    }
                    current = object
                        .parent
                        .ok_or_else(|| invalid("missing collection owner"))?;
                }
                break;
            }
            current = parent;
        }
        collection_casts.reverse();
        collection_casts.dedup_by(|later, earlier| {
            later.node.is_some()
                && later.node == earlier.node
                && later.environment.method_type_arguments.is_empty()
                && earlier.environment.method_type_arguments.is_empty()
        });
        if cached.is_some()
            && !collection_casts.is_empty()
            && let Some(frame) = self.frames.last_mut()
        {
            frame.callsite_hidden = true;
        }
        Ok(cached)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn force_find_inherited_owner(
        &self,
        owner: ObjectId,
        name: &PklString,
        entry: bool,
    ) -> Result<Option<ObjectId>, RuntimeError> {
        let mut parent = self.heap.get(owner)?.parent;
        let mut visited = SmallObjectIdSet::new();
        while let Some(id) = parent {
            if !visited.insert(id) {
                return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
            }
            let object = self.heap.get(id)?;
            if entry && object.builtin_type().is_some() {
                break;
            }
            if object.members.iter().any(|inherited| {
                inherited.name == *name
                    && !inherited.local
                    && !inherited.method
                    && inherited.entry == entry
                    && inherited.ty.is_some()
                    && inherited.type_span.is_some()
            }) {
                return Ok(Some(id));
            }
            parent = object.parent;
        }
        Ok(None)
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn force_push_frame(
        &mut self,
        receiver: ObjectId,
        owner: ObjectId,
        name: PklString,
        memoize: bool,
        method: bool,
        entry: bool,
        key: CacheKey,
        member: Member,
        entry_probe: Option<Value>,
        stolen_cache_value: bool,
        constant_value: Option<Value>,
        collection_casts: Vec<crate::heap::CollectionCast>,
        inherited_owner: Option<ObjectId>,
        implicit_default_type: Option<(TypeCheck, Span, PklString, ObjectId)>,
    ) -> Result<(), RuntimeError> {
        let mut inherited_types = Vec::new();
        if let Some(id) = inherited_owner {
            let object = self.heap.get(id)?;
            for inherited in object.members.iter().filter(|inherited| {
                inherited.name == name
                    && !inherited.local
                    && !inherited.method
                    && inherited.entry == entry
            }) {
                if let (Some(ty), Some(span)) = (&inherited.ty, inherited.type_span) {
                    let decl_name = self.program.metadata.get(inherited.code).map_or_else(
                        || inherited.name.clone(),
                        |metadata| metadata.member.clone(),
                    );
                    inherited_types.push((ty.clone(), span, decl_name, id));
                }
            }
        }
        if !stolen_cache_value && inherited_types.is_empty() && member.ty.is_none() {
            inherited_types.extend(implicit_default_type);
        }
        let object = self.heap.get(owner)?;
        let mut environment = if object.member_environments.is_empty() {
            object.environment.clone()
        } else {
            object
                .member_environments
                .get(&CacheKey {
                    owner: None,
                    name: name.clone(),
                    method,
                    entry,
                })
                .unwrap_or(&object.environment)
                .clone()
        };
        environment.outer_value = environment.this_value.clone();
        environment.this_value = Some(Value::Object(receiver));
        environment.custom_this = None;
        environment.executable_owner = environment
            .executable_owner
            .map(|parent| {
                self.heap
                    .executable_child(parent, ExecutionSite::Member(member.code))
            })
            .transpose()?;
        if environment.restore_for_bindings {
            let target = environment
                .executable_owner
                .unwrap_or_else(|| self.executable_root(member.code));
            self.copy_captured_locals(&mut environment, target)?;
            environment.restore_for_bindings = false;
        }
        environment.scopes.insert(0, Scope { receiver, owner });
        if memoize && !stolen_cache_value {
            self.heap
                .get_mut(receiver)?
                .cache_mark_evaluating(key.clone());
        }
        self.member_evaluations += usize::from(constant_value.is_none()) as u64;
        let base = self.stack.len();
        let (block, pc) = if let Some(value) = constant_value {
            self.stack.push(value);
            if let Some(block) = self.program.blocks.get(member.code) {
                (member.code, block.len() - 1)
            } else {
                (usize::MAX, 0)
            }
        } else {
            (member.code, 0)
        };
        let mut frame = self.alloc_frame(block, pc, base, environment);
        frame.force = Some(Box::new(Force {
            entry,
            entry_probe,
            publishing_cache: false,
            stolen_cache_value,
            stolen_cast: None,
            receiver,
            owner,
            name,
            cache: memoize.then_some(key),
            const_receiver: None,
            method,
            inherited_types,
            collection_casts,
            skip_typecheck: !memoize && !method,
        }));
        self.frames.push(frame);
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn resolve_member_slow(
        &mut self,
        receiver: ObjectId,
        initial_owner: ObjectId,
        mut owner: ObjectId,
        name: &PklString,
        method: bool,
        entry: bool,
    ) -> Result<SlowMemberResolution, RuntimeError> {
        let mut visited = SmallObjectIdSet::new();
        visited.insert(initial_owner);
        visited.insert(owner);
        let mut current_obj = self.heap.get(owner)?;
        loop {
            owner = match current_obj.parent {
                Some(parent) => parent,
                None if method
                    && name == "ifNonNull"
                    && (current_obj.class_definition.is_none()
                        || current_obj.class_superclass_initialized()) =>
                {
                    self.any_method(Value::Object(receiver));
                    return Ok(SlowMemberResolution::Pushed);
                }
                None if method
                    && name == "getClass"
                    && current_obj.class_superclass_initialized() =>
                {
                    let function =
                        self.native_reference_method(Value::Object(receiver), "getClass");
                    self.stack.push(function);
                    return Ok(SlowMemberResolution::Pushed);
                }
                None if method
                    && name == "toString"
                    && (current_obj.class_definition.is_none()
                        || current_obj.class_superclass_initialized()) =>
                {
                    let function =
                        self.native_reference_method(Value::Object(receiver), "objectToString");
                    self.stack.push(function);
                    return Ok(SlowMemberResolution::Pushed);
                }
                None => {
                    if !method
                        && !entry
                        && let Some(member) = self.collection_cached_property(receiver, name)?
                    {
                        return Ok(SlowMemberResolution::Found {
                            owner: receiver,
                            member,
                        });
                    }
                    if method && self.conversion_method(Value::Object(receiver), name)? {
                        return Ok(SlowMemberResolution::Pushed);
                    }
                    if !method
                        && !entry
                        && name == "default"
                        && self.object_default_member(receiver)?
                    {
                        return Ok(SlowMemberResolution::Pushed);
                    }
                    let diagnostic_receiver = if method { initial_owner } else { receiver };
                    return Err(self.missing_member(diagnostic_receiver, name, method)?);
                }
            };
            if !visited.insert(owner) {
                return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
            }
            current_obj = self.heap.get(owner)?;
            if let Some(member) = current_obj.members.iter().find(|member| {
                member.name == *name
                    && !member.local
                    && member.method == method
                    && member.entry == entry
            }) {
                return Ok(SlowMemberResolution::Found {
                    owner,
                    member: member.clone(),
                });
            }
        }
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn try_eval_trivial_member_sync(
        &mut self,
        receiver: ObjectId,
        owner: ObjectId,
        member: &Member,
        check_inherited_and_casts: bool,
        inherited_owner: Option<ObjectId>,
        collection_casts: &[crate::heap::CollectionCast],
    ) -> Option<Value> {
        enum TrivialVal {
            Val(Value),
            EmptyList,
            EmptyMap,
        }
        let code_len = self.program.blocks.get(member.code)?.len();
        if code_len == 0 {
            return None;
        }
        let (trivial, check_ty_instr_idx) = {
            let code = &self.program.blocks[member.code];
            let mut ops: [Option<(usize, &Instruction)>; 12] = [None; 12];
            let mut count = 0usize;
            for (idx, instr) in code.iter().enumerate() {
                if matches!(
                    instr,
                    Instruction::Observe(_)
                        | Instruction::ObserveNativeLiteral { .. }
                        | Instruction::PrepareMethodCall { .. }
                ) {
                    continue;
                }
                if count < ops.len() {
                    ops[count] = Some((idx, instr));
                    count += 1;
                } else {
                    return None;
                }
            }
            if count < 2 || !matches!(ops[count - 1], Some((_, Instruction::Return))) {
                return None;
            }
            let (core_len, check_ty_instr_idx) = if count >= 3
                && let Some((ty_idx, Instruction::CheckType(_))) = ops[count - 2]
            {
                (count - 2, Some(ty_idx))
            } else {
                (count - 1, None)
            };
            let box_val = |v: &Value| match v {
                Value::Int(n) => Value::Int(n.boxed()),
                Value::Bool(b) => Value::Bool(*b),
                Value::Float(f) => Value::Float(f.boxed()),
                Value::Null => Value::Null,
                other => other.clone(),
            };
            let get_member_env = || -> Option<&Environment> {
                let owner_obj = self.heap.get(owner).ok()?;
                if owner_obj.member_environments.is_empty() {
                    Some(&owner_obj.environment)
                } else {
                    Some(
                        owner_obj
                            .member_environments
                            .get(&CacheKey {
                                owner: None,
                                name: member.name.clone(),
                                method: member.method,
                                entry: member.entry,
                            })
                            .unwrap_or(&owner_obj.environment),
                    )
                }
            };
            let cached_dynamic_prop =
                |obj_id: ObjectId, prop_owner: Option<ObjectId>, prop: &PklString| {
                    let obj = self.heap.get(obj_id).ok()?;
                    if obj.collection_kind == crate::heap::CollectionKind::Dynamic
                        && obj.reference().is_none()
                        && obj.pair().is_none()
                        && obj.function.is_none()
                        && obj.native_function().is_none()
                        && (obj.class_definition.is_none() || obj.is_module)
                        && obj.member_deprecations_is_empty()
                    {
                        fast_lookup_cached(obj, prop_owner, prop, false).cloned()
                    } else {
                        None
                    }
                };
            let val = match core_len {
                1 => match ops[0]?.1 {
                    Instruction::Constant(v) => Some(TrivialVal::Val(box_val(v))),
                    Instruction::WrapNullableDefault { defined: false } => {
                        Some(TrivialVal::Val(Value::Null))
                    }
                    Instruction::MakeList { length: 0 } => Some(TrivialVal::EmptyList),
                    Instruction::LoadThis => Some(TrivialVal::Val(Value::Object(receiver))),
                    Instruction::LoadOuter => {
                        get_member_env().and_then(|env| env.this_value.clone().map(TrivialVal::Val))
                    }
                    Instruction::LoadLocal(depth) => get_member_env()
                        .filter(|env| !env.restore_for_bindings)
                        .and_then(|env| {
                            depth
                                .checked_add(1)
                                .and_then(|off| env.locals.len().checked_sub(off))
                                .map(|idx| TrivialVal::Val(box_val(&env.locals[idx])))
                        }),
                    Instruction::GetProperty {
                        name: prop,
                        owner_depth,
                        local: prop_local,
                    } => {
                        let scope = if *owner_depth == 0 {
                            Some(Scope { receiver, owner })
                        } else {
                            get_member_env()
                                .and_then(|env| env.scopes.get(*owner_depth - 1).copied())
                        };
                        scope.and_then(|s| {
                            cached_dynamic_prop(s.receiver, prop_local.then_some(s.owner), prop)
                                .map(TrivialVal::Val)
                        })
                    }
                    _ => None,
                },
                2 => match (ops[0]?.1, ops[1]?.1) {
                    (Instruction::LoadLocal(depth), Instruction::GetMember(prop)) => {
                        get_member_env()
                            .filter(|env| !env.restore_for_bindings)
                            .and_then(|env| {
                                depth
                                    .checked_add(1)
                                    .and_then(|off| env.locals.len().checked_sub(off))
                                    .and_then(|idx| match &env.locals[idx] {
                                        Value::Object(obj_id) => {
                                            cached_dynamic_prop(*obj_id, None, prop)
                                                .map(TrivialVal::Val)
                                        }
                                        _ => None,
                                    })
                            })
                    }
                    _ => None,
                },
                3 => match (ops[0]?.1, ops[1]?.1, ops[2]?.1) {
                    (
                        Instruction::LoadLocal(depth),
                        Instruction::Constant(key),
                        Instruction::Subscript { .. },
                    ) if matches!(key, Value::String(_) | Value::Int(_) | Value::Bool(_)) => {
                        get_member_env()
                            .filter(|env| !env.restore_for_bindings)
                            .and_then(|env| {
                                let idx = depth
                                    .checked_add(1)
                                    .and_then(|off| env.locals.len().checked_sub(off))?;
                                let Value::Object(map_id) = &env.locals[idx] else {
                                    return None;
                                };
                                let map_obj = self.heap.get(*map_id).ok()?;
                                if map_obj.collection_kind != crate::heap::CollectionKind::Map
                                    || map_obj.parent.is_some()
                                    || map_obj.has_object_collection_key
                                    || map_obj.instance_class.is_some()
                                    || map_obj.pair().is_some()
                                    || map_obj.reference().is_some()
                                    || map_obj.foreign_map_entry().is_some()
                                {
                                    return None;
                                }
                                let hash = equality::java_hash_on_heap(&self.heap, key).ok()?;
                                let map_index = map_obj.map_index();
                                for slot in map_index.candidates(hash) {
                                    if let Some(entry) = map_index.entry(slot)
                                        && equality::same_key(&self.heap, key, &entry.key)
                                    {
                                        return Some(TrivialVal::Val(entry.value.clone()));
                                    }
                                }
                                None
                            })
                    }
                    _ => None,
                },
                8 => match (
                    ops[0]?.1, ops[1]?.1, ops[2]?.1, ops[3]?.1, ops[4]?.1, ops[5]?.1, ops[6]?.1,
                    ops[7]?.1,
                ) {
                    (
                        Instruction::LoadLocal(depth),
                        Instruction::GetMethod(method_name),
                        Instruction::Constant(key),
                        Instruction::Call {
                            arity: 1,
                            method: true,
                        },
                        Instruction::Duplicate,
                        Instruction::JumpIfNotNull(_),
                        Instruction::Pop,
                        default_instr,
                    ) if method_name.as_utf8_bytes() == Some(b"getOrNull")
                        && matches!(key, Value::String(_) | Value::Int(_) | Value::Bool(_)) =>
                    {
                        get_member_env()
                            .filter(|env| !env.restore_for_bindings)
                            .and_then(|env| {
                                let idx = depth
                                    .checked_add(1)
                                    .and_then(|off| env.locals.len().checked_sub(off))?;
                                let Value::Object(map_id) = &env.locals[idx] else {
                                    return None;
                                };
                                let map_obj = self.heap.get(*map_id).ok()?;
                                if map_obj.collection_kind != crate::heap::CollectionKind::Map
                                    || map_obj.parent.is_some()
                                    || map_obj.has_object_collection_key
                                    || map_obj.instance_class.is_some()
                                    || map_obj.pair().is_some()
                                    || map_obj.reference().is_some()
                                    || map_obj.foreign_map_entry().is_some()
                                {
                                    return None;
                                }
                                let hash = equality::java_hash_on_heap(&self.heap, key).ok()?;
                                let map_index = map_obj.map_index();
                                for slot in map_index.candidates(hash) {
                                    if let Some(entry) = map_index.entry(slot)
                                        && equality::same_key(&self.heap, key, &entry.key)
                                    {
                                        if !entry.value.is_null() {
                                            return Some(TrivialVal::Val(entry.value.clone()));
                                        }
                                        break;
                                    }
                                }
                                match default_instr {
                                    Instruction::Constant(v) => Some(TrivialVal::Val(box_val(v))),
                                    Instruction::MakeList { length: 0 } => {
                                        Some(TrivialVal::EmptyList)
                                    }
                                    _ => None,
                                }
                            })
                    }
                    _ => None,
                },
                9 => match (
                    ops[0]?.1, ops[1]?.1, ops[2]?.1, ops[3]?.1, ops[4]?.1, ops[5]?.1, ops[6]?.1,
                    ops[7]?.1, ops[8]?.1,
                ) {
                    (
                        Instruction::LoadLocal(depth),
                        Instruction::GetMethod(method_name),
                        Instruction::Constant(key),
                        Instruction::Call {
                            arity: 1,
                            method: true,
                        },
                        Instruction::Duplicate,
                        Instruction::JumpIfNotNull(_),
                        Instruction::Pop,
                        Instruction::BeginCollection {
                            kind: crate::heap::CollectionKind::Map,
                            has_parent: false,
                            ..
                        },
                        Instruction::EndCollection,
                    ) if method_name.as_utf8_bytes() == Some(b"getOrNull")
                        && matches!(key, Value::String(_) | Value::Int(_) | Value::Bool(_)) =>
                    {
                        get_member_env()
                            .filter(|env| !env.restore_for_bindings)
                            .and_then(|env| {
                                let idx = depth
                                    .checked_add(1)
                                    .and_then(|off| env.locals.len().checked_sub(off))?;
                                let Value::Object(map_id) = &env.locals[idx] else {
                                    return None;
                                };
                                let map_obj = self.heap.get(*map_id).ok()?;
                                if map_obj.collection_kind != crate::heap::CollectionKind::Map
                                    || map_obj.parent.is_some()
                                    || map_obj.has_object_collection_key
                                    || map_obj.instance_class.is_some()
                                    || map_obj.pair().is_some()
                                    || map_obj.reference().is_some()
                                    || map_obj.foreign_map_entry().is_some()
                                {
                                    return None;
                                }
                                let hash = equality::java_hash_on_heap(&self.heap, key).ok()?;
                                let map_index = map_obj.map_index();
                                for slot in map_index.candidates(hash) {
                                    if let Some(entry) = map_index.entry(slot)
                                        && equality::same_key(&self.heap, key, &entry.key)
                                    {
                                        if !entry.value.is_null() {
                                            return Some(TrivialVal::Val(entry.value.clone()));
                                        }
                                        break;
                                    }
                                }
                                Some(TrivialVal::EmptyMap)
                            })
                    }
                    _ => None,
                },
                _ => None,
            }?;
            (val, check_ty_instr_idx)
        };
        let value = match trivial {
            TrivialVal::Val(v) => v,
            TrivialVal::EmptyList => {
                Value::Object(self.empty_strict_collection(crate::heap::CollectionKind::List))
            }
            TrivialVal::EmptyMap => {
                Value::Object(self.empty_strict_collection(crate::heap::CollectionKind::Map))
            }
        };
        let builtin_fast_classes = self.builtin_fast_classes;
        let allow_constraints = self.active_type_trackers == 0;
        if let Some(ty_idx) = check_ty_instr_idx {
            let need_resolve = {
                let Instruction::CheckType(ty) = &self.program.blocks[member.code][ty_idx] else {
                    return None;
                };
                let owner_obj = self.heap.get(owner).ok()?;
                let env = if owner_obj.member_environments.is_empty() {
                    &owner_obj.environment
                } else {
                    owner_obj
                        .member_environments
                        .get(&CacheKey {
                            owner: None,
                            name: member.name.clone(),
                            method: member.method,
                            entry: member.entry,
                        })
                        .unwrap_or(&owner_obj.environment)
                };
                if !env.type_arguments.is_empty() || !env.method_type_arguments.is_empty() {
                    return None;
                }
                match fast_eval_type_in_poll(
                    ty,
                    &value,
                    env,
                    &self.heap,
                    &self.resolved_declarations,
                    &self.program,
                    builtin_fast_classes,
                    owner_obj.is_module.then_some(owner),
                    Some(&mut self.verified_strict_collections),
                    allow_constraints,
                    0,
                ) {
                    Some(true) => None,
                    Some(false) => return None,
                    None => {
                        if ty.has_declared() && owner_obj.member_environments.is_empty() {
                            Some(ty.clone())
                        } else {
                            return None;
                        }
                    }
                }
            };
            if let Some(ty_owned) = need_resolve {
                let resolved = self.resolve_property_type(member.code, owner, &ty_owned)?;
                let owner_obj = self.heap.get(owner).ok()?;
                if fast_eval_type_in_poll(
                    &resolved,
                    &value,
                    &owner_obj.environment,
                    &self.heap,
                    &self.resolved_declarations,
                    &self.program,
                    builtin_fast_classes,
                    owner_obj.is_module.then_some(owner),
                    Some(&mut self.verified_strict_collections),
                    allow_constraints,
                    0,
                ) != Some(true)
                {
                    return None;
                }
            }
        }
        if check_inherited_and_casts {
            if let Some(inh_owner) = inherited_owner {
                let mut need_resolve: Vec<(usize, TypeCheck)> = Vec::new();
                {
                    let inh_obj = self.heap.get(inh_owner).ok()?;
                    if !inh_obj.environment.type_arguments.is_empty()
                        || !inh_obj.environment.method_type_arguments.is_empty()
                    {
                        return None;
                    }
                    for inherited in inh_obj.members.iter().filter(|m| {
                        m.name == member.name && !m.local && !m.method && m.entry == member.entry
                    }) {
                        if let (Some(ty), Some(_)) = (&inherited.ty, inherited.type_span) {
                            match fast_eval_type_in_poll(
                                ty,
                                &value,
                                &inh_obj.environment,
                                &self.heap,
                                &self.resolved_declarations,
                                &self.program,
                                builtin_fast_classes,
                                inh_obj.is_module.then_some(inh_owner),
                                Some(&mut self.verified_strict_collections),
                                allow_constraints,
                                0,
                            ) {
                                Some(true) => {}
                                Some(false) => return None,
                                None => {
                                    if ty.has_declared() {
                                        need_resolve.push((inherited.code, ty.clone()));
                                    } else {
                                        return None;
                                    }
                                }
                            }
                        }
                    }
                }
                for (decl_code, ty_owned) in need_resolve {
                    let resolved = self.resolve_property_type(decl_code, inh_owner, &ty_owned)?;
                    let inh_obj = self.heap.get(inh_owner).ok()?;
                    if fast_eval_type_in_poll(
                        &resolved,
                        &value,
                        &inh_obj.environment,
                        &self.heap,
                        &self.resolved_declarations,
                        &self.program,
                        builtin_fast_classes,
                        inh_obj.is_module.then_some(inh_owner),
                        Some(&mut self.verified_strict_collections),
                        allow_constraints,
                        0,
                    ) != Some(true)
                    {
                        return None;
                    }
                }
            }
            for cast in collection_casts {
                if !cast.environment.type_arguments.is_empty()
                    || !cast.environment.method_type_arguments.is_empty()
                    || fast_eval_type_in_poll(
                        &cast.ty,
                        &value,
                        &cast.environment,
                        &self.heap,
                        &self.resolved_declarations,
                        &self.program,
                        builtin_fast_classes,
                        None,
                        Some(&mut self.verified_strict_collections),
                        allow_constraints,
                        0,
                    ) != Some(true)
                {
                    return None;
                }
            }
        }
        Some(value)
    }

    pub(super) fn try_force_trivial_property_sync(
        &mut self,
        receiver: ObjectId,
        owner: ObjectId,
        member: &Member,
    ) -> Result<Option<Value>, RuntimeError> {
        if self.active_type_trackers != 0
            || member.local
            || member.method
            || member.entry
            || member.name == "default"
            || self.frames.last().is_some_and(|f| f.equality_run.is_some())
        {
            return Ok(None);
        }
        let recv_obj = self.heap.get(receiver)?;
        if recv_obj.cache_index.len() != recv_obj.cache_slots.len()
            || !recv_obj.cache_index.can_fast_append_no_rehash()
        {
            return Ok(None);
        }
        let owner_obj = self.heap.get(owner)?;
        if !owner_obj.member_values.is_empty() || owner_obj.mirror().is_some() {
            return Ok(None);
        }
        let key = CacheKey {
            entry: false,
            owner: None,
            name: member.name.clone(),
            method: false,
        };
        if let Some(entry) = recv_obj.cache_get(&key) {
            return Ok(match entry {
                CacheEntry::Completed(v) => Some(v.clone()),
                CacheEntry::Evaluating => None,
            });
        }
        let mut inherited_owner: Option<ObjectId> = None;
        if member.ty.is_none() {
            let mut parent = owner_obj.parent;
            let mut visited = SmallObjectIdSet::new();
            while let Some(id) = parent {
                if !visited.insert(id) {
                    return Ok(None);
                }
                let obj = self.heap.get(id)?;
                if obj.members.iter().any(|inherited| {
                    inherited.name == member.name
                        && !inherited.local
                        && !inherited.method
                        && !inherited.entry
                        && inherited.ty.is_some()
                        && inherited.type_span.is_some()
                }) {
                    inherited_owner = Some(id);
                    break;
                }
                parent = obj.parent;
            }
        }
        let Some(value) =
            self.try_eval_trivial_member_sync(receiver, owner, member, true, inherited_owner, &[])
        else {
            return Ok(None);
        };
        self.member_evaluations += 1;
        self.complete_cache_probe(receiver, key, value.clone(), None)?;
        Ok(Some(value))
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn require_const(
        &self,
        initial: ObjectId,
        name: &PklString,
        local: bool,
        method: bool,
    ) -> Result<(), RuntimeError> {
        let mut owner = Some(initial);
        let mut visited = SmallObjectIdSet::new();
        while let Some(id) = owner {
            if !visited.insert(id) {
                return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
            }
            let object = self.heap.get(id)?;
            if let Some(member) = object.members.iter().find(|member| {
                &member.name == name && member.local == local && member.method == method
            }) {
                if member.constant {
                    return Ok(());
                }
                let (verb, kind, reference) = if method {
                    ("call", "method", "reference this method")
                } else {
                    ("reference", "property", "reference this property")
                };
                let mut error = RuntimeError::new(
                    ErrorKind::Type,
                    PklString::from(format!("Cannot {verb} {kind} `"))
                        .concat(name)
                        .concat(&"` from here because it is not `const`.".into()),
                );
                error.hint = Some(
                    PklString::from(format!(
                        "To fix, do either of:\n1. Add modifier `const` to {kind} `"
                    ))
                    .concat(name)
                    .concat(
                        &format!("`\n2. Self-import this module, and {reference} from the import.")
                            .into(),
                    ),
                );
                return Err(error);
            }
            if local {
                break;
            }
            owner = object.parent;
        }
        if method
            && (matches!(name.as_str(), Some("toString" | "ifNonNull"))
                || matches!(
                    name.as_str(),
                    Some("hasProperty" | "getProperty" | "getPropertyOrNull")
                ) && self.typed_has_property_available(initial)?)
        {
            return Err(Self::non_const_method_error(
                name.as_str().expect("known builtin method"),
            ));
        }
        Ok(())
    }

    fn comparison_hint(lhs: &PklString) -> PklString {
        PklString::from(
            "This code is interpreted as a method call with type arguments.\n\
             If you meant to write a comparison expression instead, wrap the left-hand side with parentheses:\n\n(",
        )
        .concat(lhs)
        .concat(&") < ...".into())
    }

    fn current_call_comparison_lhs(&self) -> Option<&PklString> {
        let frame = self.frames.last()?;
        let pc = frame.pc.saturating_sub(1);
        self.program
            .metadata
            .get(frame.block)?
            .call_comparison_lhs
            .get(&pc)
    }

    /// Match lexical candidate visibility without evaluating candidate members.
    fn implicit_member_suggestions(
        &self,
        frame: &Frame,
        name: &PklString,
        arity: isize,
        comparison_lhs: Option<&PklString>,
    ) -> Option<PklString> {
        use crate::diagnostic::MemberSuggestion;

        let mut candidates = Vec::new();
        // Lexical owners include local declarations; receiver ancestry below does not.
        for scope in &frame.environment.scopes {
            let Ok(object) = self.heap.get(scope.owner) else {
                continue;
            };
            let mut declared_methods = Vec::new();
            for member in object.members.iter().filter(|member| {
                !member.entry
                    && (!object.module_initializing()
                        || object.published_module_members_contains(&member.code))
            }) {
                if !member.method
                    || (member.local && !object.is_module && object.class_definition.is_none())
                {
                    candidates.push(MemberSuggestion::Property(member.name.clone()));
                } else if let Some((signature, arity)) = self
                    .program
                    .metadata
                    .get(member.code)
                    .and_then(|metadata| metadata.method_signature.as_ref())
                {
                    declared_methods.push(MemberSuggestion::Method {
                        name: member.name.clone(),
                        signature: signature.clone(),
                        arity: *arity,
                    });
                }
            }
            if object.is_module {
                candidates.push(MemberSuggestion::Property("output".into()));
            }
            // Each lexical owner's properties precede its declared methods; both
            // precede candidates from enclosing owners and the base module.
            candidates.extend(declared_methods);
        }
        candidates.extend(
            crate::diagnostic_names::BASE_PROPERTIES
                .iter()
                .map(|name| MemberSuggestion::Property((*name).into())),
        );
        candidates.extend(
            crate::diagnostic_names::MODULE_METHODS
                .iter()
                .chain(crate::diagnostic_names::BASE_METHODS)
                .map(|(name, signature, arity)| MemberSuggestion::Method {
                    name: (*name).into(),
                    signature: (*signature).into(),
                    arity: *arity,
                }),
        );
        let is_custom_this = matches!(
            self.program
                .blocks
                .get(frame.block)
                .and_then(|code| code.get(frame.pc.saturating_sub(1))),
            Some(
                Instruction::GetImplicitCustomProperty(_) | Instruction::GetImplicitCustomMethod(_)
            )
        );
        let receiver = if is_custom_this {
            frame
                .environment
                .custom_this
                .and_then(|slot| self.heap.custom_this(slot).ok().flatten())
                .and_then(|value| value.as_object().ok())
        } else {
            frame
                .environment
                .this_value
                .as_ref()
                .and_then(|value| value.as_object().ok())
                .or_else(|| frame.environment.scopes.first().map(|scope| scope.receiver))
        };
        let mut current = receiver;
        let mut visited = BTreeSet::new();
        let mut receiver_methods = Vec::new();
        while let Some(id) = current {
            if !visited.insert(id) {
                break;
            }
            let Ok(object) = self.heap.get(id) else {
                break;
            };
            for member in object.members.iter().filter(|member| {
                !member.entry
                    && !member.local
                    && (!object.module_initializing()
                        || object.published_module_members_contains(&member.code))
            }) {
                if !member.method {
                    candidates.push(MemberSuggestion::Property(member.name.clone()));
                } else if let Some((signature, arity)) = self
                    .program
                    .metadata
                    .get(member.code)
                    .and_then(|metadata| metadata.method_signature.as_ref())
                {
                    receiver_methods.push(MemberSuggestion::Method {
                        name: member.name.clone(),
                        signature: signature.clone(),
                        arity: *arity,
                    });
                }
            }
            current = object.parent;
        }
        candidates.extend(receiver_methods);
        if let Some(lhs) = comparison_lhs
            && candidates.iter().any(
                |candidate| matches!(candidate, MemberSuggestion::Property(prop) if prop == name),
            )
        {
            return Some(Self::comparison_hint(lhs));
        }
        crate::diagnostic::ordered_member_suggestions(name, arity, candidates)
    }

    /// VmExceptionBuilder enumerates the live prototype, never the full template.
    fn missing_member(
        &self,
        receiver: ObjectId,
        name: &PklString,
        method: bool,
    ) -> Result<RuntimeError, RuntimeError> {
        if self.heap.get(receiver)?.is_module {
            let module_name = self
                .heap
                .get(receiver)?
                .class_definition
                .as_ref()
                .map_or(&self.program.module_name, |class| &class.name);
            let kind = if method { "method" } else { "property" };
            let mut error = RuntimeError::new(
                ErrorKind::MissingMember,
                PklString::from(format!("Cannot find {kind} `"))
                    .concat(name)
                    .concat(&"` in module `".into())
                    .concat(module_name)
                    .concat(&"`.".into()),
            );
            {
                let mut properties = vec![PklString::from("output")];
                let mut methods = Vec::new();
                let mut current = Some(receiver);
                let mut seen = BTreeSet::new();
                while let Some(id) = current {
                    if !seen.insert(id) {
                        return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
                    }
                    let object = self.heap.get(id)?;
                    for member in object.members.iter().filter(|member| {
                        !member.local
                            && !member.entry
                            && (!object.module_initializing()
                                || object.published_module_members_contains(&member.code))
                    }) {
                        if !member.method {
                            properties.push(member.name.clone());
                        } else if let Some((signature, arity)) = self
                            .program
                            .metadata
                            .get(member.code)
                            .and_then(|metadata| metadata.method_signature.as_ref())
                        {
                            methods.push((member.name.clone(), signature.clone(), *arity));
                        }
                    }
                    current = object.parent;
                }
                methods.extend(crate::diagnostic_names::MODULE_METHODS.iter().map(
                    |(name, signature, arity)| {
                        (PklString::from(*name), PklString::from(*signature), *arity)
                    },
                ));
                let arity = if method {
                    self.frames
                        .last()
                        .and_then(|frame| {
                            self.program.metadata.get(frame.block).and_then(|metadata| {
                                metadata.method_arities.get(&frame.pc.saturating_sub(1))
                            })
                        })
                        .copied()
                        .unwrap_or(0) as isize
                } else {
                    -1
                };
                if method
                    && let Some(lhs) = self.current_call_comparison_lhs()
                    && properties.iter().any(|prop| prop == name)
                {
                    error.message = PklString::from("Cannot find method `")
                        .concat(name)
                        .concat(&"`.".into());
                    error.hint = Some(Self::comparison_hint(lhs));
                    return Ok(error);
                }
                error.hint =
                    crate::diagnostic::member_suggestions(name, arity, &properties, &methods)
                        .or_else(|| {
                            if !method {
                                return None;
                            }
                            let mut names: Vec<_> =
                                methods.into_iter().map(|method| method.0).collect();
                            names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                            names.dedup();
                            Some(
                                PklString::from("Available methods in module `")
                                    .concat(module_name)
                                    .concat(&"`:\n".into())
                                    .concat(&PklString::join(&names, "\n")),
                            )
                        });
                if method || error.hint.is_some() {
                    return Ok(error);
                }
            }
            let mut names = self
                .heap
                .get(receiver)?
                .members
                .iter()
                .filter(|member| {
                    !member.local
                        && member.method == method
                        && (!self
                            .heap
                            .get(receiver)
                            .expect("module")
                            .module_initializing()
                            || self
                                .heap
                                .get(receiver)
                                .expect("module")
                                .published_module_members_contains(&member.code))
                })
                .map(|member| member.name.clone())
                .collect::<Vec<_>>();
            if !method {
                names.push("output".into());
            }
            names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            names.dedup();
            error.hint = Some(
                PklString::from(if method {
                    "Available methods in module `"
                } else {
                    "Available properties in module `"
                })
                .concat(module_name)
                .concat(&"`:\n".into())
                .concat(&PklString::join(&names, "\n")),
            );
            return Ok(error);
        }
        let class = collections::typed_class(&self.heap, receiver)?;
        let object = self.heap.get(receiver)?;
        if object.pair().is_some() {
            // Pair stores its fields outside ordinary object members. Diagnostic
            // candidates still come from its pinned class declarations.
            return Ok(self.builtin_member_error("Pair", name, method));
        }
        let dynamic = class.is_none()
            && object.collection_kind == crate::heap::CollectionKind::Dynamic
            && object.reference().is_none()
            && !object.ref_module();
        if class.is_none() && !dynamic {
            if object.pair().is_none() && object.reference().is_none() && !object.ref_module() {
                let class_name = format!("{:?}", object.collection_kind);
                let (properties, methods) =
                    crate::diagnostic_names::collection_members(&class_name);
                let properties = properties
                    .into_iter()
                    .map(PklString::from)
                    .collect::<Vec<_>>();
                let methods = methods
                    .into_iter()
                    .map(|(name, signature, arity)| (name.into(), signature.into(), arity))
                    .collect::<Vec<_>>();
                let arity = if method {
                    self.frames
                        .last()
                        .and_then(|frame| {
                            self.program.metadata.get(frame.block).and_then(|meta| {
                                meta.method_arities.get(&frame.pc.saturating_sub(1))
                            })
                        })
                        .copied()
                        .unwrap_or(0) as isize
                } else {
                    -1
                };
                if method
                    && let Some(lhs) = self.current_call_comparison_lhs()
                    && properties.iter().any(|prop| prop == name)
                {
                    let mut error = RuntimeError::new(
                        ErrorKind::MissingMember,
                        PklString::from("Cannot find method `")
                            .concat(name)
                            .concat(&"`.".into()),
                    );
                    error.hint = Some(Self::comparison_hint(lhs));
                    return Ok(error);
                }
                let mut error = RuntimeError::new(
                    ErrorKind::MissingMember,
                    if method {
                        PklString::from("Cannot find method `")
                            .concat(name)
                            .concat(&"` in class `".into())
                            .concat(&PklString::from(&class_name))
                            .concat(&"`.".into())
                    } else {
                        PklString::from("Cannot find property `")
                            .concat(name)
                            .concat(&"` in object of type `".into())
                            .concat(&PklString::from(&class_name))
                            .concat(&"`.".into())
                    },
                );
                error.hint =
                    crate::diagnostic::member_suggestions(name, arity, &properties, &methods)
                        .or_else(|| {
                            let mut names = if method {
                                methods.into_iter().map(|m| m.0).collect()
                            } else {
                                properties
                            };
                            names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                            names.dedup();
                            Some(if method {
                                PklString::from("Available methods in class `")
                                    .concat(&PklString::from(&class_name))
                                    .concat(&"`:\n".into())
                                    .concat(&PklString::join(&names, "\n"))
                            } else {
                                PklString::from("Available properties:\n").concat(&if names
                                    .is_empty()
                                {
                                    "(none)".into()
                                } else {
                                    PklString::join(&names, "\n")
                                })
                            })
                        });
                return Ok(error);
            }
            return Ok(RuntimeError::new(
                ErrorKind::MissingMember,
                PklString::from("missing member ").concat(name),
            ));
        }
        let mut properties = Vec::new();
        let mut method_groups = Vec::new();
        let mut current = Some(receiver);
        let mut visited = BTreeSet::new();
        while let Some(id) = current {
            if !visited.insert(id) {
                return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
            }
            let object = self.heap.get(id)?;
            let mut methods = Vec::new();
            for member in object.members.iter().filter(|m| !m.local && !m.entry) {
                if member.method {
                    if let Some(signature) = self
                        .program
                        .metadata
                        .get(member.code)
                        .and_then(|m| m.method_signature.clone())
                    {
                        methods.push((member.name.clone(), signature.0, signature.1));
                    }
                } else {
                    properties.push(member.name.clone());
                }
            }
            method_groups.push(methods);
            // Diagnostic metadata follows the same explicit builtin ancestry.
            if let Some(ty) = &object.builtin_type() {
                let inherited = match classes::BuiltinClass::from_type(ty) {
                    Some(classes::BuiltinClass::Any) => {
                        &crate::diagnostic_names::TYPED_METHODS[..3]
                    }
                    Some(classes::BuiltinClass::Typed) => {
                        &crate::diagnostic_names::TYPED_METHODS[3..]
                    }
                    Some(classes::BuiltinClass::Class) => {
                        properties.push(PklString::from("simpleName"));
                        &[]
                    }
                    _ => &[],
                };
                method_groups.push(
                    inherited
                        .iter()
                        .map(|(name, signature, arity)| {
                            (PklString::from(*name), PklString::from(*signature), *arity)
                        })
                        .collect(),
                );
            }
            current = object.parent;
        }
        if dynamic {
            // Dynamic's inherited hidden default is a real readable builtin
            // property (base.pkl:2015), hence also an available-name candidate.
            properties.push("default".into());
            method_groups.push(
                crate::diagnostic_names::DYNAMIC_METHODS
                    .iter()
                    .map(|(name, signature, arity)| {
                        (PklString::from(*name), PklString::from(*signature), *arity)
                    })
                    .collect(),
            );
        }
        // VmClass.getAllMethods merges ancestors first; overriding a method
        // replaces its definition without moving its insertion position.
        let mut methods: Vec<(PklString, PklString, usize)> = Vec::new();
        for candidate in method_groups.into_iter().rev().flatten() {
            if let Some(existing) = methods.iter_mut().find(|m| m.0 == candidate.0) {
                *existing = candidate;
            } else {
                methods.push(candidate);
            }
        }
        let arity = if method {
            self.frames
                .last()
                .and_then(|frame| {
                    self.program.metadata.get(frame.block).and_then(|metadata| {
                        metadata.method_arities.get(&frame.pc.saturating_sub(1))
                    })
                })
                .copied()
                .map_or(0, |n| n as isize)
        } else {
            -1
        };
        let class_name = class.map_or_else(
            || PklString::from("Dynamic"),
            |class| {
                reference::type_name(
                    &TypeCheck::Class {
                        module: class.module.clone(),
                        id: class.id,
                        name: class.name,
                    },
                    &self.program.module_name,
                )
            },
        );
        if method
            && let Some(lhs) = self.current_call_comparison_lhs()
            && properties.iter().any(|prop| prop == name)
        {
            let mut error = RuntimeError::new(
                ErrorKind::MissingMember,
                PklString::from("Cannot find method `")
                    .concat(name)
                    .concat(&"`.".into()),
            );
            error.hint = Some(Self::comparison_hint(lhs));
            return Ok(error);
        }
        let mut error = RuntimeError::new(
            ErrorKind::MissingMember,
            if method {
                PklString::from("Cannot find method `")
                    .concat(name)
                    .concat(&"` in class `".into())
                    .concat(&PklString::from(&class_name))
                    .concat(&"`.".into())
            } else {
                PklString::from("Cannot find property `")
                    .concat(name)
                    .concat(&"` in object of type `".into())
                    .concat(&PklString::from(&class_name))
                    .concat(&"`.".into())
            },
        );
        error.hint = crate::diagnostic::member_suggestions(name, arity, &properties, &methods)
            .or_else(|| {
                let mut names = if method {
                    methods.into_iter().map(|m| m.0).collect()
                } else {
                    properties
                };
                names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                names.dedup();
                Some(if method {
                    PklString::from("Available methods in class `")
                        .concat(&PklString::from(&class_name))
                        .concat(&"`:\n".into())
                        .concat(&PklString::join(&names, "\n"))
                } else {
                    PklString::from("Available properties:\n").concat(&if names.is_empty() {
                        "(none)".into()
                    } else {
                        PklString::join(&names, "\n")
                    })
                })
            });
        Ok(error)
    }

    /// Find an inherited declaration without forcing its initializer. Typed object
    /// validation starts at the class prototype, not an instance's cached value.
    fn inherited_member(
        &self,
        parent: ObjectId,
        member: &Member,
    ) -> Result<Option<&Member>, RuntimeError> {
        let mut current = Some(parent);
        let mut visited = SmallObjectIdSet::new();
        let mut definition = None;
        while let Some(id) = current {
            if !visited.insert(id) {
                return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
            }
            let object = self.heap.get(id)?;
            if let Some(inherited) = object.members.iter().find(|inherited| {
                !inherited.local
                    && inherited.entry == member.entry
                    && inherited.method == member.method
                    && inherited.name == member.name
            }) {
                // VmClass.collectAllProperties keeps an inherited declaration
                // when a prototype override has no type annotation. Value dispatch
                // still uses that closest override in force_key_mode_prepared.
                if inherited.method || inherited.ty.is_some() {
                    return Ok(Some(inherited));
                }
                definition = Some(inherited);
            }
            current = object.parent;
        }
        Ok(definition)
    }

    fn method_function_block(&self, member_code: usize) -> usize {
        self.program
            .blocks
            .get(member_code)
            .and_then(|code| {
                code.iter().find_map(|instr| match instr {
                    Instruction::MakeFunction { block, .. } => Some(*block),
                    _ => None,
                })
            })
            .unwrap_or(member_code)
    }

    fn qualified_member_name(&self, block: usize) -> PklString {
        let Some(meta) = self.program.metadata.get(block) else {
            return PklString::default();
        };
        let module = meta
            .source
            .as_ref()
            .map(|s| &s.module_name)
            .unwrap_or(&self.program.module_name);
        module.concat(&meta.member)
    }

    fn builtin_superclass_method_info(
        &self,
        parent: ObjectId,
        name: &PklString,
    ) -> Result<Option<(&'static str, usize)>, RuntimeError> {
        let mut current = Some(parent);
        let mut visited = SmallObjectIdSet::new();
        let mut is_ref_domain = false;
        while let Some(id) = current {
            if !visited.insert(id) {
                return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
            }
            let object = self.heap.get(id)?;
            if object
                .class_definition
                .as_ref()
                .is_some_and(|def| def.id == reference::DOMAIN_ID)
            {
                is_ref_domain = true;
            }
            current = object.parent;
        }
        Ok(match name.as_str() {
            Some("renderReference") if is_ref_domain => {
                Some(("pkl.ref#AbstractDomain.renderReference", 0))
            }
            Some("toDynamic") => Some(("pkl.base#Typed.toDynamic", 0)),
            Some("toMap") => Some(("pkl.base#Typed.toMap", 0)),
            Some("hasProperty") => Some(("pkl.base#Typed.hasProperty", 0)),
            Some("getProperty") => Some(("pkl.base#Typed.getProperty", 0)),
            Some("getPropertyOrNull") => Some(("pkl.base#Typed.getPropertyOrNull", 0)),
            Some("ifNonNull") => Some(("pkl.base#Any.ifNonNull", 1)),
            Some("toString") => Some(("pkl.base#Any.toString", 0)),
            Some("getClass") => Some(("pkl.base#Any.getClass", 0)),
            _ => None,
        })
    }

    fn validate_class_override(
        &self,
        parent: ObjectId,
        member: &Member,
    ) -> Result<(), RuntimeError> {
        if member.local {
            return Ok(());
        }
        let Some(inherited) = self.inherited_member(parent, member)? else {
            return Ok(());
        };
        if member.method {
            if inherited.constant && !member.constant {
                return Err(RuntimeError::new(
                    ErrorKind::Type,
                    PklString::from("Method `")
                        .concat(&member.name)
                        .concat(&"` must be const because it overrides a const method.".into()),
                ));
            }
            return Ok(());
        }
        let parent_class = self
            .heap
            .get(parent)?
            .class_definition
            .as_ref()
            .ok_or_else(|| invalid("missing parent class"))?;
        let parent_name = if self.heap.get(parent)?.is_module {
            parent_class.name.clone()
        } else if parent_class.id == reference::ACCESS_ID {
            PklString::from("pkl.ref#Access")
        } else {
            parent_class
                .module
                .as_ref()
                .unwrap_or(&self.program.module_name)
                .concat(&"#".into())
                .concat(&parent_class.name)
        };
        // UnresolvedPropertyNode resolves the type, then checks fixed, then const.
        for (modifier, actual, expected) in [
            ("fixed", member.fixed, inherited.fixed),
            ("const", member.constant, inherited.constant),
        ] {
            if actual == expected {
                continue;
            }
            let metadata = self.program.metadata.get(member.code);
            let mut error = if expected {
                let mut error =
                    RuntimeError::new(ErrorKind::Type, format!("Missing modifier `{modifier}`."));
                error.hint = Some(PklString::from("Property `").concat(&member.name).concat(&format!("` must be declared {modifier}, because it overrides a {modifier} property on parent class `").into()).concat(&parent_name).concat(&"`.".into()));
                error.span = metadata.and_then(|m| m.declaration);
                error
            } else {
                let mut error = RuntimeError::new(
                    ErrorKind::Type,
                    PklString::from(format!(
                        "Modifier `{modifier}` cannot be applied to property `"
                    ))
                    .concat(&member.name)
                    .concat(&"`.".into()),
                );
                error.hint = Some(PklString::from("Property `").concat(&member.name).concat(&format!("` cannot be declared {modifier}, because it overrides a non-{modifier} property on parent class `").into()).concat(&parent_name).concat(&"`.".into()));
                error.span = metadata.and_then(|m| {
                    if modifier == "fixed" {
                        m.fixed_span
                    } else {
                        m.const_span
                    }
                });
                error
            };
            // Class initialization errors belong to the class's call target.
            if error.span.is_none() {
                error.span = metadata.and_then(|m| m.declaration);
            }
            return Err(error);
        }
        Ok(())
    }

    fn validate_object_override(
        &self,
        parent: ObjectId,
        member: &Member,
    ) -> Result<(), RuntimeError> {
        let Some(inherited) = self.inherited_member(parent, member)? else {
            return Ok(());
        };
        if member.method {
            if inherited.constant && !member.constant {
                return Err(RuntimeError::new(
                    ErrorKind::Type,
                    PklString::from("Method `")
                        .concat(&member.name)
                        .concat(&"` must be const because it overrides a const method.".into()),
                ));
            }
        } else if inherited.constant || inherited.fixed {
            let metadata = self.program.metadata.get(member.code);
            let action = if metadata.is_some_and(|m| m.amendment) {
                "amend"
            } else {
                "assign to"
            };
            let modifier = if inherited.constant { "const" } else { "fixed" };
            let mut error = RuntimeError::new(
                ErrorKind::Type,
                PklString::from(format!("Cannot {action} {modifier} property `"))
                    .concat(&member.name)
                    .concat(&"`.".into()),
            );
            error.span = metadata.and_then(|m| m.declaration);
            return Err(error);
        }
        Ok(())
    }

    fn validate_object_members(
        &self,
        parent: ObjectId,
        members: &[Member],
    ) -> Result<(), RuntimeError> {
        if !collections::is_typed_class(&self.heap, parent)? {
            for member in members.iter().filter(|member| !member.local) {
                self.validate_object_override(parent, member)?;
            }
            return Ok(());
        }
        // Fast zero-allocation validation pass: walk the ancestor chain once
        // without allocating BTreeSet/Vec/PklStrings unless a missing member
        // error actually needs to be formatted.
        let mut class_parent = None;
        let mut class_initializing = false;
        let mut has_class_name = false;
        let mut ancestor = Some(parent);
        if let [single] = members {
            if single.local {
                // Still check for cycle along parent chain only when needed — actually
                // a non-cyclic parent chain returns Ok(()) directly.
                let mut cur = Some(parent);
                let mut hops = 0u32;
                let mut visited = SmallObjectIdSet::new();
                while let Some(id) = cur {
                    hops += 1;
                    if hops > 4 && !visited.insert(id) {
                        return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
                    }
                    cur = self.heap.get(id)?.parent;
                }
                return Ok(());
            }
            // Fast unrolled walk: skip SmallObjectIdSet init for chains <= 4 hops (99%+ of objects).
            let mut visited_inline = [parent; 4];
            let mut visited_len = 0usize;
            let mut visited_overflow: Option<SmallObjectIdSet> = None;
            let mut found_decl = false;
            while let Some(id) = ancestor {
                if let Some(set) = &mut visited_overflow {
                    if !set.insert(id) {
                        return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
                    }
                } else if visited_inline[..visited_len].contains(&id) {
                    return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
                } else if visited_len < visited_inline.len() {
                    visited_inline[visited_len] = id;
                    visited_len += 1;
                } else {
                    let mut set = SmallObjectIdSet::new();
                    for prev in visited_inline {
                        set.insert(prev);
                    }
                    set.insert(id);
                    visited_overflow = Some(set);
                }
                let object = self.heap.get(id)?;
                if !has_class_name && object.class_definition.is_some() {
                    class_parent = Some(id);
                    class_initializing = object.class_initializing();
                    has_class_name = true;
                }
                if !found_decl
                    && object.members.iter().any(|old| {
                        !old.local && old.name == single.name && old.method == single.method
                    })
                {
                    found_decl = true;
                }
                ancestor = object.parent;
            }
            if !has_class_name {
                return self.validate_object_override(parent, single);
            }
            if found_decl || (class_initializing && !single.method) {
                return self.validate_object_override(class_parent.unwrap_or(parent), single);
            }
        } else if self.validate_object_members_multi(parent, members)? {
            return Ok(());
        }
        self.validate_object_members_cold_error(parent, members)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn validate_object_members_multi(
        &self,
        parent: ObjectId,
        members: &[Member],
    ) -> Result<bool, RuntimeError> {
        let mut class_parent = None;
        let mut class_parent_idx = 0usize;
        let mut class_initializing = false;
        let mut has_class_name = false;
        let mut ancestor = Some(parent);
        let mut visited = SmallObjectIdSet::new();
        let mut all_found = true;
        let mut chain_inline = [parent; 8];
        let mut chain_len = 0usize;
        let mut chain_overflow: Option<Vec<ObjectId>> = None;
        while let Some(id) = ancestor {
            if !visited.insert(id) {
                return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
            }
            let cur_idx = chain_overflow.as_ref().map_or(chain_len, Vec::len);
            if let Some(vec) = &mut chain_overflow {
                vec.push(id);
            } else if chain_len < chain_inline.len() {
                chain_inline[chain_len] = id;
                chain_len += 1;
            } else {
                let mut vec = chain_inline.to_vec();
                vec.push(id);
                chain_overflow = Some(vec);
            }
            let object = self.heap.get(id)?;
            if !has_class_name && object.class_definition.is_some() {
                class_parent = Some(id);
                class_parent_idx = cur_idx;
                class_initializing = object.class_initializing();
                has_class_name = true;
            }
            ancestor = object.parent;
        }
        if !has_class_name {
            for member in members.iter().filter(|m| !m.local) {
                self.validate_object_override(parent, member)?;
            }
            return Ok(true);
        }
        let chain: &[ObjectId] = chain_overflow
            .as_deref()
            .unwrap_or(&chain_inline[..chain_len]);
        let mut need_override_error = false;
        for member in members.iter().filter(|m| !m.local) {
            if class_initializing && !member.method {
                need_override_error = true;
                continue;
            }
            let mut found = false;
            for (idx, &id) in chain.iter().enumerate() {
                if let Ok(obj) = self.heap.get(id)
                    && let Some(old) = obj.members.iter().find(|old| {
                        !old.local && old.name == member.name && old.method == member.method
                    })
                {
                    found = true;
                    if idx >= class_parent_idx {
                        let forbidden = if member.method {
                            old.constant && !member.constant
                        } else {
                            old.constant || old.fixed
                        };
                        if forbidden {
                            need_override_error = true;
                        }
                        break;
                    }
                }
            }
            if !found {
                all_found = false;
                break;
            }
        }
        if all_found {
            if need_override_error {
                let target = class_parent.unwrap_or(parent);
                for member in members.iter().filter(|m| !m.local) {
                    self.validate_object_override(target, member)?;
                }
            }
            return Ok(true);
        }
        Ok(false)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn validate_object_members_cold_error(
        &self,
        parent: ObjectId,
        members: &[Member],
    ) -> Result<(), RuntimeError> {
        // Cold error path: collect full property names and diagnostics.
        let mut ancestor = Some(parent);
        let mut declared = BTreeSet::new();
        let mut property_names = Vec::new();
        let mut class_name = None;
        let mut class_parent = None;
        let mut class_initializing = false;
        let mut visited = SmallObjectIdSet::new();
        while let Some(id) = ancestor {
            if !visited.insert(id) {
                return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
            }
            let object = self.heap.get(id)?;
            if class_name.is_none() {
                if object.class_definition.is_some() {
                    class_parent = Some(id);
                    class_initializing = object.class_initializing();
                }
                class_name = object
                    .class_definition
                    .as_ref()
                    .map(|class| class.name.clone());
            }
            property_names.extend(
                object
                    .members
                    .iter()
                    .filter(|member| !member.local && !member.method)
                    .map(|member| member.name.clone()),
            );
            declared.extend(
                object
                    .members
                    .iter()
                    .filter(|member| !member.local)
                    .map(|member| (member.name.clone(), member.method)),
            );
            ancestor = object.parent;
        }
        if let Some(class_name) = class_name {
            // Typed amendments diagnose the class prototype. A module
            // prototype retains its own ModuleInfo name, including when the
            // receiver being amended adopted that class from another module.
            let module_name = class_parent
                .filter(|id| self.heap.get(*id).is_ok_and(|object| object.is_module))
                .map(|_| class_name.clone());
            let class_label = if let Some(id) = class_parent {
                let class = self
                    .heap
                    .get(id)?
                    .class_definition
                    .as_ref()
                    .expect("class metadata");
                reference::type_name(
                    &TypeCheck::Class {
                        module: class.module.clone(),
                        id: class.id,
                        name: class_name,
                    },
                    &self.program.module_name,
                )
            } else {
                self.program
                    .module_name
                    .concat(&"#".into())
                    .concat(&class_name)
            };
            for member in members.iter().filter(|member| !member.local) {
                if !(declared.contains(&(member.name.clone(), member.method))
                    || class_initializing && !member.method)
                {
                    let mut error = RuntimeError::new(
                        ErrorKind::MissingMember,
                        if let Some(module_name) = &module_name {
                            PklString::from("Cannot find property `")
                                .concat(&member.name)
                                .concat(&"` in module `".into())
                                .concat(module_name)
                                .concat(&"`.".into())
                        } else {
                            PklString::from("Cannot find property `")
                                .concat(&member.name)
                                .concat(&"` in object of type `".into())
                                .concat(&class_label)
                                .concat(&"`.".into())
                        },
                    );
                    error.span = self
                        .program
                        .metadata
                        .get(member.code)
                        .and_then(|metadata| metadata.declaration);
                    error.hint = crate::diagnostic::property_suggestions(
                        &member.name,
                        property_names.clone(),
                        false,
                    )
                    .or_else(|| {
                        let mut names = property_names.clone();
                        names.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
                        names.dedup();
                        Some(if let Some(module_name) = &module_name {
                            PklString::from("Available properties in module `")
                                .concat(module_name)
                                .concat(&"`:\n".into())
                                .concat(&PklString::join(&names, "\n"))
                        } else {
                            PklString::from("Available properties:\n").concat(
                                &if names.is_empty() {
                                    "(none)".into()
                                } else {
                                    PklString::join(&names, "\n")
                                },
                            )
                        })
                    });
                    return Err(error);
                }
                self.validate_object_override(class_parent.unwrap_or(parent), member)?;
            }
        } else {
            for member in members.iter().filter(|m| !m.local) {
                self.validate_object_override(parent, member)?;
            }
        }
        Ok(())
    }

    fn object_method_signature_frame(&self, frame: &Frame) -> bool {
        // InvokeObjectMethodNode requests this lazy call target with raw
        // CallTarget.call(owner, owner), before creating a DirectCallNode.
        // Derive the unavailable caller from the active initialization frame,
        // so caught failures cannot leave a hidden flag on a retained caller.
        frame.force.as_ref().is_some_and(|force| force.method)
            && matches!(
                self.program
                    .blocks
                    .get(frame.block)
                    .and_then(|code| code.first()),
                Some(Instruction::BeginObjectMethodSignature)
            )
    }

    fn executable_root(&mut self, block: usize) -> ExecutableOwnerId {
        if let Some(&owner) = self.executable_roots.get(&block) {
            return owner;
        }
        let owner = self.heap.allocate_executable();
        self.executable_roots.insert(block, owner);
        self.declaration_roots_dirty = true;
        owner
    }

    fn current_executable(&mut self) -> Result<ExecutableOwnerId, RuntimeError> {
        let frame = self
            .frames
            .last()
            .ok_or_else(|| invalid("missing executable frame"))?;
        if let Some(owner) = frame.environment.executable_owner {
            return Ok(owner);
        }
        // None denotes the canonical static template, not an uninitialized
        // captured owner. A prior check must not change how later function or
        // object literals clone their code state on this invocation's path.
        Ok(self.executable_root(frame.block))
    }

    /// The pinned Java node replaces itself before evaluating either selected
    /// read. Keep both that choice and the local declaration across failed or
    /// suspended values, while each invocation still supplies owner/receiver.
    #[inline(never)]
    fn read_ambiguous_property(
        &mut self,
        name: PklString,
        owner_depth: usize,
        needs_const: bool,
    ) -> Result<(), RuntimeError> {
        let scope = self.scope(owner_depth)?;
        let executable = self.current_executable()?;
        let frame = self.frames.last().expect("ambiguous read frame");
        let site = (frame.block, frame.pc - 1);
        let local = match self.heap.ambiguous_locality(executable, site)? {
            Some(local) => local,
            None => {
                // VmObject.hasMember checks only this receiver's declarations,
                // with local identifiers distinct from public identifiers.
                let local = !self.heap.get(scope.receiver)?.members.iter().any(|member| {
                    member.name == name && !member.local && !member.method && !member.entry
                });
                self.heap.specialize_locality(executable, site, local)?;
                local
            }
        };
        let resolved = if local {
            match self.heap.resolved_local(executable, site)? {
                Some(member) => Some(member),
                None => {
                    let member = self
                        .heap
                        .get(scope.owner)?
                        .members
                        .iter()
                        .find(|member| {
                            member.name == name && member.local && !member.method && !member.entry
                        })
                        .cloned()
                        .ok_or_else(|| {
                            RuntimeError::new(
                                ErrorKind::MissingMember,
                                PklString::from("missing local member ")
                                    .concat(&name)
                                    .concat(&"".into()),
                            )
                        })?;
                    // ReadLocalPropertyNode publishes its declaration before
                    // checking constness; a failed value must not re-resolve it.
                    self.heap.publish_local(executable, site, member.clone())?;
                    if needs_const {
                        self.require_const(scope.owner, &name, true, false)?;
                    }
                    Some(member)
                }
            }
        } else {
            if needs_const {
                self.require_const(scope.receiver, &name, false, false)?;
            }
            None
        };
        self.force_key_mode_prepared(
            scope.receiver,
            if local { scope.owner } else { scope.receiver },
            name,
            local,
            true,
            false,
            false,
            false,
            false,
            resolved,
        )
    }

    fn current_custom_this(&self) -> Result<Option<Value>, RuntimeError> {
        match self
            .frames
            .last()
            .expect("active frame")
            .environment
            .custom_this
        {
            Some(slot) => self.heap.custom_this(slot),
            None => Ok(None),
        }
    }

    fn set_current_custom_this(&mut self, value: Option<Value>) -> Result<(), RuntimeError> {
        let frame = self.frames.last_mut().expect("active frame");
        match frame.environment.custom_this {
            Some(slot) => self.heap.set_custom_this(slot, value),
            None => {
                if value.is_some() {
                    frame.environment.custom_this = Some(self.heap.allocate_custom_this(value));
                }
                Ok(())
            }
        }
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn invoke_function(
        &mut self,
        id: ObjectId,
        arguments: Vec<Value>,
        method: bool,
    ) -> Result<(), RuntimeError> {
        self.invoke_function_with_type_args(id, arguments, method, None)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn invoke_function_with_type_args(
        &mut self,
        id: ObjectId,
        arguments: Vec<Value>,
        method: bool,
        type_args: Option<Vec<RuntimeTypeArgument>>,
    ) -> Result<(), RuntimeError> {
        if let Some(native) = self.heap.get(id)?.native_function().cloned() {
            if native.name.as_ref() == "contains" {
                return self.invoke_set_contains(id, native, arguments);
            }
            if matches!(native.name.as_ref(), "containsKey" | "getOrNull") {
                return self.invoke_map_lookup(id, native, arguments);
            }
            return self.invoke_reference_native(native, arguments);
        }
        let arity = arguments.len();
        let object = self.heap.get(id)?;
        let function = object
            .function
            .as_ref()
            .ok_or_else(|| invalid("invalid function handle"))?;
        if !function.method && method {
            return Err(RuntimeError::new(
                ErrorKind::Type,
                "function values must be invoked with apply",
            ));
        }
        // An amendment without object parameters is a forwarding call target
        // (AmendFunctionNode's SimpleRootNode). The original function checks
        // the actual arguments, retaining both its declaration and the wrapper
        // frame in diagnostics.
        if function.arity != arity
            && object
                .amendment()
                .is_none_or(|amendment| amendment.parameter_count > 0 && amendment.initial)
        {
            let mut error = RuntimeError::new(
                ErrorKind::Type,
                expected_function_arguments_msg(function.arity, arity),
            );
            if let Some(origin) = object
                .amendment()
                .and_then(|amendment| amendment.origin.clone())
                .or_else(|| object.mixin().and_then(|(_, _, origin)| origin.clone()))
            {
                error.frames.push(origin);
            } else if let Some(metadata) = self.program.metadata.get(function.block)
                && let Some(span) = metadata.declaration
            {
                error.frames.push(RuntimeFrame {
                    anonymous: false,
                    source: metadata.source.clone(),
                    span,
                    member: metadata.member.clone(),
                });
            }
            return Err(error);
        }
        if self.frames.len() >= 4096 {
            return Err(RuntimeError::new(
                ErrorKind::Cycle,
                "evaluation frame limit exceeded",
            ));
        }
        let amendment_arguments = object
            .amendment()
            .filter(|amendment| amendment.initial && amendment.parameter_count > 0)
            .map(|_| arguments.clone());
        let mut environment = object.environment.clone();
        environment.outer_value = environment.this_value.clone();
        if let Some(receiver) = &function.captured_this {
            environment.this_value = Some(receiver.clone());
        }
        // A function call creates a logical frame, unlike a constraint bytecode
        // continuation. Its lexical capture must not supply the mutable slot.
        environment.custom_this = None;
        environment.copy_locals.clear();
        environment.restore_for_bindings = false;
        let block = function.block;
        let type_param_count = self
            .program
            .metadata
            .get(block)
            .map_or(0, |meta| meta.type_parameter_count);
        if let Some(type_args) = type_args {
            for (index, arg) in type_args.into_iter().enumerate() {
                environment
                    .method_type_arguments
                    .insert((block, index), arg);
            }
        } else if type_param_count > 0 && !environment.method_type_arguments.is_empty() {
            for index in 0..type_param_count {
                environment.method_type_arguments.remove(&(block, index));
            }
        }
        environment
            .locals
            .extend(arguments.into_iter().map(Value::boxed));
        let lambda = !function.method;
        let base = self.stack.len();
        let mut frame = self.alloc_frame(block, 0, base, environment);
        frame.lambda = lambda;
        frame.function_owner = Some(id);
        frame.amendment_arguments = amendment_arguments;
        self.frames.push(frame);
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_push_active_method_call(
        &mut self,
        method_on_stack: bool,
        type_args: Option<Box<[CallTypeArg]>>,
    ) -> Result<(), RuntimeError> {
        let method = if method_on_stack {
            match self.stack.last() {
                Some(Value::Function(id)) => Some(*id),
                _ => None,
            }
        } else {
            None
        };
        let resolved_type_args = if let Some(args) = type_args {
            let expected = if let Some(id) = method {
                let object = self.heap.get(id)?;
                if let Some(function) = &object.function {
                    self.program
                        .metadata
                        .get(function.block)
                        .map_or(0, |meta| meta.type_parameter_count)
                } else {
                    0
                }
            } else {
                0
            };
            let caller_env = self
                .frames
                .last()
                .expect("active frame")
                .environment
                .clone();
            let mut runtime_args = Vec::with_capacity(args.len());
            for arg in args.iter() {
                let ty = arg.ty.substituted(&caller_env)?;
                let resolved_ty = if ty.has_declared() {
                    let Some(resolved) = self.resolve_metadata_type(&ty, &caller_env)? else {
                        return Ok(());
                    };
                    resolved
                } else {
                    ty
                };
                runtime_args.push(RuntimeTypeArgument {
                    ty: resolved_ty,
                    span: arg.span,
                    owner_member: arg.owner_member.clone(),
                    source: arg.source.clone(),
                    environment: Some(Box::new(caller_env.clone())),
                });
            }
            if runtime_args.len() != expected {
                return Err(RuntimeError::new(
                    ErrorKind::Type,
                    expected_type_arguments_msg(expected, runtime_args.len()),
                ));
            }
            Some(runtime_args)
        } else {
            None
        };
        self.frames
            .last_mut()
            .expect("active frame")
            .active_method_calls
            .push(ActiveMethodCall {
                method,
                type_args: resolved_type_args,
            });
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_infer_method_argument_parent(&mut self, arg_index: usize) -> Result<(), RuntimeError> {
        let (method_id, active_type_args) = {
            let Some(active) = self
                .frames
                .last()
                .and_then(|frame| frame.active_method_calls.last())
            else {
                return Err(cannot_infer_parent());
            };
            let Some(method_id) = active.method else {
                return Err(cannot_infer_parent());
            };
            (method_id, active.type_args.clone())
        };
        let (fn_block, mut method_env) = {
            let method_obj = self.heap.get(method_id)?;
            let Some(function) = &method_obj.function else {
                return Err(cannot_infer_parent());
            };
            if !function.method {
                return Err(cannot_infer_parent());
            }
            (function.block, method_obj.environment.clone())
        };
        let Some(meta) = self.program.metadata.get(fn_block) else {
            return Err(cannot_infer_parent());
        };
        if arg_index >= meta.method_parameter_types.len() {
            let empty = self.empty_object(crate::heap::CollectionKind::Dynamic);
            self.stack.push(Value::Object(empty));
            return Ok(());
        }
        let param_ty = meta.method_parameter_types[arg_index].clone();
        if matches!(param_ty.resolved(), TypeCheck::Unknown) {
            let empty = self.empty_object(crate::heap::CollectionKind::Dynamic);
            self.stack.push(Value::Object(empty));
            return Ok(());
        }
        if let TypeCheck::Declared { recipe, .. } = param_ty.unaliased()
            && matches!(
                self.program.type_recipes[*recipe].kind,
                type_resolution::TypeRecipeKind::Module
                    | type_resolution::TypeRecipeKind::This { .. }
            )
        {
            return Err(cannot_infer_parent());
        }
        if let Some(type_args) = active_type_args {
            for (index, arg) in type_args.into_iter().enumerate() {
                method_env
                    .method_type_arguments
                    .insert((fn_block, index), arg);
            }
        } else if meta.type_parameter_count > 0 {
            for index in 0..meta.type_parameter_count {
                method_env.method_type_arguments.remove(&(fn_block, index));
            }
        }
        let source = meta
            .method_parameter_sources
            .get(arg_index)
            .and_then(Clone::clone)
            .unwrap_or_else(|| TypeArgumentSource {
                span: meta.declaration.unwrap_or(Span::new(0, 0)),
                text: "".into(),
            });
        let origin = meta.declaration.map(|span| RuntimeFrame {
            anonymous: false,
            source: meta.source.clone(),
            span,
            member: meta.member.concat(&".default".into()),
        });
        self.frames
            .last_mut()
            .expect("active frame")
            .generic_default = Some(Box::new(generics::GenericDefaultRun::method_arg(
            param_ty, source, origin, method_env,
        )));
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_emit_module_warning(
        &mut self,
        warning: crate::resolver::ModuleTypeWarning,
    ) -> Result<(), RuntimeError> {
        let frame = self.frames.last().expect("module warning frame");
        let source = self
            .program
            .metadata
            .get(frame.block)
            .and_then(|metadata| metadata.source.clone())
            .or_else(|| self.context.primary_source.clone());
        let Some(source) = source else {
            return Ok(());
        };
        let module_name = &source.module_name;
        let body = match &warning.kind {
            crate::resolver::ModuleTypeWarningKind::Annotation => {
                PklString::from("Cannot reference `module` type within an annotation body.")
            }
            crate::resolver::ModuleTypeWarningKind::Class => {
                PklString::from("Cannot reference `module` type within a class body.")
            }
            crate::resolver::ModuleTypeWarningKind::TypeAlias => {
                PklString::from("Cannot reference `module` type within a type alias body.")
            }
            crate::resolver::ModuleTypeWarningKind::ConstProperty(member) => {
                let sep = if member.starts_with("#") { "" } else { "#" };
                PklString::from("Cannot reference `module` type from const property `")
                    .concat(module_name)
                    .concat(&sep.into())
                    .concat(member)
                    .concat(&"`.".into())
            }
            crate::resolver::ModuleTypeWarningKind::ConstMethod(member) => {
                let sep = if member.starts_with("#") { "" } else { "#" };
                PklString::from("Cannot reference `module` type from const method `")
                    .concat(module_name)
                    .concat(&sep.into())
                    .concat(member)
                    .concat(&"`.".into())
            }
        };
        let message = body.concat(&" This will be an error in a future release.".into());
        let log_frame = tracing::source_frame(&source, warning.span)?;
        self.log_buffer.extend(message.encode_utf16());
        self.log_buffer.push(u16::from(b'\n'));
        let event = Arc::new(crate::logging::LogEvent {
            level: crate::logging::LogLevel::Warn,
            message,
            frame: log_frame,
        });
        if !self.begin_log_delivery(event)? {
            self.frames
                .last_mut()
                .expect("module warning frame")
                .module_warning_pending = true;
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_pending_run(&mut self) -> Result<bool, RuntimeError> {
        if let Some(frame) = self.frames.last() {
            if frame.glob.is_some() {
                self.step_glob()?;
                return Ok(true);
            }
            if frame.guest_catch.is_some() {
                self.finish_guest_catch()?;
                return Ok(true);
            }
            if frame.type_resolution.is_some() && frame.module_load.is_none() {
                self.step_declared_type()?;
                return Ok(true);
            }
            if frame.module_load.is_some() {
                self.step_module()?;
                return Ok(true);
            }
            if frame.generic_default.is_some() {
                self.step_generic_default()?;
                return Ok(true);
            }
            if frame.equality_run.is_some() {
                self.step_equality()?;
                return Ok(true);
            }
            if self.mapping_cast_failure_pending() {
                self.step_mapping_cast_failure()?;
                return Ok(true);
            }
            if self
                .frames
                .last()
                .is_some_and(|frame| frame.type_run.is_some())
            {
                self.step_type()?;
                return Ok(true);
            }
            if self
                .frames
                .last()
                .is_some_and(|frame| frame.reflection.is_some())
            {
                self.step_reflection()?;
                return Ok(true);
            }
            if self
                .frames
                .last()
                .is_some_and(|frame| frame.analysis.is_some())
            {
                self.step_analysis()?;
                return Ok(true);
            }
            if self
                .frames
                .last()
                .is_some_and(|frame| frame.net_run.is_some())
            {
                self.step_net()?;
                return Ok(true);
            }
            if self
                .frames
                .last()
                .is_some_and(|frame| frame.syntax_run.is_some())
            {
                self.step_syntax()?;
                return Ok(true);
            }
            if self
                .frames
                .last()
                .is_some_and(|frame| frame.deep_force.is_some())
            {
                self.step_deep_force()?;
                return Ok(true);
            }
            if self
                .frames
                .last()
                .is_some_and(|frame| frame.yaml_parse.is_some())
            {
                self.step_yaml_parse()?;
                return Ok(true);
            }
            if self
                .frames
                .last()
                .is_some_and(|frame| frame.json_parse.is_some())
            {
                self.step_json_parse()?;
                return Ok(true);
            }
            if self
                .frames
                .last()
                .is_some_and(|frame| frame.pcf_render.is_some())
            {
                self.step_pcf()?;
                return Ok(true);
            }
            if self
                .frames
                .last()
                .is_some_and(|frame| frame.collection_join.is_some())
            {
                self.step_collection_join()?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_fast_simple_ref(
        &mut self,
        frame_block: usize,
        frame_pc: usize,
    ) -> Option<Result<(), RuntimeError>> {
        enum SimpleStepOp {
            Constant(Value),
            LoadLocal(usize),
            StoreLocal(usize),
            PushLocal,
            PopLocal,
            LoadThis,
            LoadOuter,
            LoadModule,
            Input(usize),
            Duplicate,
            Pop,
            Swap,
            NonNull,
            StripNullDefault,
            WrapNullableDefault(bool),
            Observe(Span),
            CheckInterpolate,
            FinishInterpolation(usize),
            ToString,
            Jump(usize),
            JumpIfFalse(usize),
            JumpIfNull(usize),
            JumpIfNotNull(usize),
            AddIntConstant(i64),
            Negate,
            Not,
            CheckBoolean,
            Equal,
            NotEqual,
            Add,
            Subtract,
            Multiply,
            Divide,
            IntegerDivide,
            Remainder,
            Power,
            Less,
            LessEqual,
            Greater,
            GreaterEqual,
            CheckByte,
            MakeBytes(usize),
            EmptyDynamic,
            CheckLogicalLeft(bool),
            CheckLogicalRight(bool),
            MakeFunction {
                block: usize,
                arity: usize,
                method: bool,
                capture_custom_this: bool,
            },
            MakeBuiltinInstance(usize),
            IntSeqConstructor,
            MakeIntSeq,
            CheckIntSeqStep,
            BeginIntSeq(int_seq::Operation),
            IntSeqNext(usize),
            IntSeqAccept,
            EndIntSeq,
            BeginCollectionTransform(collection_transforms::Transform),
            BeginCollectionProjection(collection_transforms::Projection),
            RotateStackRight(usize),
            PopActiveMethodCall,
            CallWithActive {
                arity: usize,
                method: bool,
            },
            PublishModuleMember(usize),
            FinishModule,
        }

        let instr_ref = self
            .program
            .blocks
            .get(frame_block)
            .and_then(|block| block.get(frame_pc))?;
        let op = match instr_ref {
            Instruction::Constant(v) => SimpleStepOp::Constant(v.clone()),
            &Instruction::LoadLocal(d) => SimpleStepOp::LoadLocal(d),
            &Instruction::StoreLocal(d) => SimpleStepOp::StoreLocal(d),
            Instruction::PushLocal => SimpleStepOp::PushLocal,
            Instruction::PopLocal => SimpleStepOp::PopLocal,
            Instruction::LoadThis => SimpleStepOp::LoadThis,
            Instruction::LoadOuter => SimpleStepOp::LoadOuter,
            Instruction::LoadModule => SimpleStepOp::LoadModule,
            &Instruction::Input(i) => SimpleStepOp::Input(i),
            Instruction::Duplicate => SimpleStepOp::Duplicate,
            Instruction::Pop => SimpleStepOp::Pop,
            Instruction::Swap => SimpleStepOp::Swap,
            Instruction::NonNull => SimpleStepOp::NonNull,
            Instruction::StripNullDefault => SimpleStepOp::StripNullDefault,
            &Instruction::WrapNullableDefault { defined } => {
                SimpleStepOp::WrapNullableDefault(defined)
            }
            &Instruction::Observe(span) => SimpleStepOp::Observe(span),
            Instruction::CheckInterpolate => SimpleStepOp::CheckInterpolate,
            &Instruction::FinishInterpolation(n) => SimpleStepOp::FinishInterpolation(n),
            Instruction::ToString => SimpleStepOp::ToString,
            &Instruction::Jump(t) => SimpleStepOp::Jump(t),
            &Instruction::JumpIfFalse(t) => SimpleStepOp::JumpIfFalse(t),
            &Instruction::JumpIfNull(t) => SimpleStepOp::JumpIfNull(t),
            &Instruction::JumpIfNotNull(t) => SimpleStepOp::JumpIfNotNull(t),
            &Instruction::AddIntConstant(k) => SimpleStepOp::AddIntConstant(k),
            Instruction::Negate => SimpleStepOp::Negate,
            Instruction::Not => SimpleStepOp::Not,
            Instruction::CheckBoolean => SimpleStepOp::CheckBoolean,
            Instruction::Equal => SimpleStepOp::Equal,
            Instruction::NotEqual => SimpleStepOp::NotEqual,
            Instruction::Add => SimpleStepOp::Add,
            Instruction::Subtract => SimpleStepOp::Subtract,
            Instruction::Multiply => SimpleStepOp::Multiply,
            Instruction::Divide => SimpleStepOp::Divide,
            Instruction::IntegerDivide => SimpleStepOp::IntegerDivide,
            Instruction::Remainder => SimpleStepOp::Remainder,
            Instruction::Power => SimpleStepOp::Power,
            Instruction::Less => SimpleStepOp::Less,
            Instruction::LessEqual => SimpleStepOp::LessEqual,
            Instruction::Greater => SimpleStepOp::Greater,
            Instruction::GreaterEqual => SimpleStepOp::GreaterEqual,
            Instruction::CheckByte => SimpleStepOp::CheckByte,
            &Instruction::MakeBytes { length } => SimpleStepOp::MakeBytes(length),
            Instruction::EmptyDynamic => SimpleStepOp::EmptyDynamic,
            &Instruction::CheckLogicalLeft { or } => SimpleStepOp::CheckLogicalLeft(or),
            &Instruction::CheckLogicalRight { or } => SimpleStepOp::CheckLogicalRight(or),
            &Instruction::MakeFunction {
                block,
                arity,
                method,
                capture_custom_this,
            } => SimpleStepOp::MakeFunction {
                block,
                arity,
                method,
                capture_custom_this,
            },
            &Instruction::MakeBuiltinInstance { template } => {
                SimpleStepOp::MakeBuiltinInstance(template)
            }
            Instruction::IntSeqConstructor => SimpleStepOp::IntSeqConstructor,
            Instruction::MakeIntSeq => SimpleStepOp::MakeIntSeq,
            Instruction::CheckIntSeqStep => SimpleStepOp::CheckIntSeqStep,
            &Instruction::BeginIntSeq(op) => SimpleStepOp::BeginIntSeq(op),
            &Instruction::IntSeqNext { end } => SimpleStepOp::IntSeqNext(end),
            Instruction::IntSeqAccept => SimpleStepOp::IntSeqAccept,
            Instruction::EndIntSeq => SimpleStepOp::EndIntSeq,
            &Instruction::BeginCollectionTransform(op) => {
                SimpleStepOp::BeginCollectionTransform(op)
            }
            &Instruction::BeginCollectionProjection(op) => {
                SimpleStepOp::BeginCollectionProjection(op)
            }
            &Instruction::RotateStackRight(n) => SimpleStepOp::RotateStackRight(n),
            Instruction::PopActiveMethodCall => SimpleStepOp::PopActiveMethodCall,
            &Instruction::CallWithActive { arity, method } => {
                SimpleStepOp::CallWithActive { arity, method }
            }
            &Instruction::PublishModuleMember { code } => SimpleStepOp::PublishModuleMember(code),
            Instruction::FinishModule => SimpleStepOp::FinishModule,
            _ => return None,
        };
        let res = match op {
            SimpleStepOp::Constant(v) => {
                self.stack.push(v);
                Ok(())
            }
            SimpleStepOp::LoadLocal(d) => self.step_instruction(Instruction::LoadLocal(d)),
            SimpleStepOp::StoreLocal(d) => self.step_instruction(Instruction::StoreLocal(d)),
            SimpleStepOp::PushLocal => self.step_instruction(Instruction::PushLocal),
            SimpleStepOp::PopLocal => self.step_instruction(Instruction::PopLocal),
            SimpleStepOp::LoadThis => self.step_instruction(Instruction::LoadThis),
            SimpleStepOp::LoadOuter => self.step_load_outer_instruction(),
            SimpleStepOp::LoadModule => self.step_instruction(Instruction::LoadModule),
            SimpleStepOp::Input(i) => self.step_instruction(Instruction::Input(i)),
            SimpleStepOp::Duplicate => self.step_instruction(Instruction::Duplicate),
            SimpleStepOp::Pop => self.pop().map(|_| ()),
            SimpleStepOp::Swap => self.collection_instruction(Instruction::Swap),
            SimpleStepOp::NonNull => self.step_instruction(Instruction::NonNull),
            SimpleStepOp::StripNullDefault => self.step_instruction(Instruction::StripNullDefault),
            SimpleStepOp::WrapNullableDefault(defined) => {
                self.step_instruction(Instruction::WrapNullableDefault { defined })
            }
            SimpleStepOp::Observe(span) => {
                if self.active_type_trackers == 0 {
                    Ok(())
                } else {
                    self.step_instruction(Instruction::Observe(span))
                }
            }
            SimpleStepOp::CheckInterpolate => self.step_instruction(Instruction::CheckInterpolate),
            SimpleStepOp::FinishInterpolation(n) => {
                finish_interpolation_on_stack(&mut self.stack, n, &mut self.scratch_utf8)
            }
            SimpleStepOp::ToString => self.step_to_string(),
            SimpleStepOp::Jump(t) => self.jump(t),
            SimpleStepOp::JumpIfFalse(t) => self.step_jump_if_false_instruction(t),
            SimpleStepOp::JumpIfNull(t) => self.step_instruction(Instruction::JumpIfNull(t)),
            SimpleStepOp::JumpIfNotNull(t) => self.step_instruction(Instruction::JumpIfNotNull(t)),
            SimpleStepOp::AddIntConstant(k) => {
                self.step_instruction_arithmetic(Instruction::AddIntConstant(k))
            }
            SimpleStepOp::Negate => self.step_instruction_arithmetic(Instruction::Negate),
            SimpleStepOp::Not => self.step_instruction_arithmetic(Instruction::Not),
            SimpleStepOp::CheckBoolean => {
                self.step_instruction_arithmetic(Instruction::CheckBoolean)
            }
            SimpleStepOp::Equal => self.step_instruction_arithmetic(Instruction::Equal),
            SimpleStepOp::NotEqual => self.step_instruction_arithmetic(Instruction::NotEqual),
            SimpleStepOp::Add => self.step_instruction_arithmetic(Instruction::Add),
            SimpleStepOp::Subtract => self.step_instruction_arithmetic(Instruction::Subtract),
            SimpleStepOp::Multiply => self.step_instruction_arithmetic(Instruction::Multiply),
            SimpleStepOp::Divide => self.step_instruction_arithmetic(Instruction::Divide),
            SimpleStepOp::IntegerDivide => {
                self.step_instruction_arithmetic(Instruction::IntegerDivide)
            }
            SimpleStepOp::Remainder => self.step_instruction_arithmetic(Instruction::Remainder),
            SimpleStepOp::Power => self.step_instruction_arithmetic(Instruction::Power),
            SimpleStepOp::Less => self.step_instruction_arithmetic(Instruction::Less),
            SimpleStepOp::LessEqual => self.step_instruction_arithmetic(Instruction::LessEqual),
            SimpleStepOp::Greater => self.step_instruction_arithmetic(Instruction::Greater),
            SimpleStepOp::GreaterEqual => {
                self.step_instruction_arithmetic(Instruction::GreaterEqual)
            }
            SimpleStepOp::CheckByte => self.check_byte(),
            SimpleStepOp::MakeBytes(length) => self.step_cold_ops_make_bytes(length),
            SimpleStepOp::EmptyDynamic => {
                let empty = self.empty_object(crate::heap::CollectionKind::Dynamic);
                self.stack.push(Value::Object(empty));
                Ok(())
            }
            SimpleStepOp::CheckLogicalLeft(or) => self.step_cold_ops_check_logical(or, true),
            SimpleStepOp::CheckLogicalRight(or) => self.step_cold_ops_check_logical(or, false),
            SimpleStepOp::MakeFunction {
                block,
                arity,
                method,
                capture_custom_this,
            } => self.step_make_function(block, arity, method, capture_custom_this),
            SimpleStepOp::MakeBuiltinInstance(template) => self.step_make_instance(template, true),
            SimpleStepOp::IntSeqConstructor => {
                let value = self.int_seq_constructor();
                self.stack.push(value);
                Ok(())
            }
            SimpleStepOp::MakeIntSeq => self.make_int_seq(),
            SimpleStepOp::CheckIntSeqStep => self.check_int_seq_step(),
            SimpleStepOp::BeginIntSeq(op) => self.begin_int_seq(op),
            SimpleStepOp::IntSeqNext(end) => self.int_seq_next(end),
            SimpleStepOp::IntSeqAccept => self.int_seq_accept(),
            SimpleStepOp::EndIntSeq => self.end_int_seq(),
            SimpleStepOp::BeginCollectionTransform(op) => self.begin_collection_transform(op),
            SimpleStepOp::BeginCollectionProjection(op) => self.begin_collection_projection(op),
            SimpleStepOp::RotateStackRight(n) => {
                self.step_instruction(Instruction::RotateStackRight(n))
            }
            SimpleStepOp::PopActiveMethodCall => {
                self.frames
                    .last_mut()
                    .expect("active frame")
                    .active_method_calls
                    .pop();
                Ok(())
            }
            SimpleStepOp::CallWithActive { arity, method } => {
                self.step_call_with_active_instruction(arity, method)
            }
            SimpleStepOp::PublishModuleMember(code) => {
                self.step_instruction_declarations(Instruction::PublishModuleMember { code })
            }
            SimpleStepOp::FinishModule => {
                self.step_instruction_declarations(Instruction::FinishModule)
            }
        };
        Some(res)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn clone_type_instruction(instr: &Instruction) -> Instruction {
        match instr {
            Instruction::ResolveType(ty) => Instruction::ResolveType(ty.clone()),
            Instruction::ResolvedClass(ty) => Instruction::ResolvedClass(ty.clone()),
            Instruction::ResolvedSupertype { ty, label } => Instruction::ResolvedSupertype {
                ty: ty.clone(),
                label: label.clone(),
            },
            Instruction::BuiltinClass(ty) => Instruction::BuiltinClass(ty.clone()),
            Instruction::BindLocal { depth, ty } => Instruction::BindLocal {
                depth: *depth,
                ty: ty.clone(),
            },
            Instruction::CheckType(ty) => Instruction::CheckType(ty.clone()),
            Instruction::CheckTypeIfGenericArgs(ty) => {
                Instruction::CheckTypeIfGenericArgs(ty.clone())
            }
            Instruction::TestType(ty) => Instruction::TestType(ty.clone()),
            Instruction::ResolvedDefault { ty, origin } => Instruction::ResolvedDefault {
                ty: ty.clone(),
                origin: origin.clone(),
            },
            Instruction::ResolvedInferredParent {
                ty,
                origin,
                cache,
                object_method,
            } => Instruction::ResolvedInferredParent {
                ty: ty.clone(),
                origin: origin.clone(),
                cache: *cache,
                object_method: *object_method,
            },
            Instruction::ValidateTypeArguments { ty, aliases } => {
                Instruction::ValidateTypeArguments {
                    ty: ty.clone(),
                    aliases: aliases.clone(),
                }
            }
            Instruction::GenericConstructorParent { ty, source, cache } => {
                Instruction::GenericConstructorParent {
                    ty: ty.clone(),
                    source: source.clone(),
                    cache: *cache,
                }
            }
            Instruction::SetCollectionTypeDefault { ty, origin } => {
                Instruction::SetCollectionTypeDefault {
                    ty: ty.clone(),
                    origin: origin.clone(),
                }
            }
            _ => unreachable!("clone_type_instruction"),
        }
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_slow_instruction(
        &mut self,
        frame_index: usize,
        instruction: Instruction,
    ) -> Result<(), RuntimeError> {
        let instruction = if matches!(
            &instruction,
            Instruction::ResolveType(_)
                | Instruction::ResolvedClass(_)
                | Instruction::ResolvedSupertype { .. }
                | Instruction::BuiltinClass(_)
                | Instruction::BindLocal { .. }
                | Instruction::CheckType(_)
                | Instruction::CheckTypeIfGenericArgs(_)
                | Instruction::TestType(_)
                | Instruction::ResolvedDefault { .. }
                | Instruction::ResolvedInferredParent { .. }
                | Instruction::ValidateTypeArguments { .. }
                | Instruction::GenericConstructorParent { .. }
                | Instruction::SetCollectionTypeDefault { .. }
        ) {
            let Some(resolved) = self.resolve_instruction_types(instruction)? else {
                return Ok(());
            };
            resolved
        } else {
            instruction
        };
        // Compiling pinned bundled declarations must not retain the large
        // general instruction-dispatch frame on the native stack. Evaluation
        // still starts in the ordinary module initializer and can yield there.
        let result = if matches!(instruction, Instruction::LoadBaseModule) {
            self.import_stdlib("pkl:base").map(|_| ())
        } else if matches!(instruction, Instruction::LoadProtobufModule) {
            self.import_stdlib("pkl:protobuf").map(|_| ())
        } else if matches!(instruction, Instruction::LoadPklBinaryModule) {
            self.import_stdlib("pkl:pklbinary").map(|_| ())
        } else if matches!(instruction, Instruction::LoadXmlModule) {
            self.import_stdlib("pkl:xml").map(|_| ())
        } else if matches!(instruction, Instruction::LoadJsonnetModule) {
            self.import_stdlib("pkl:jsonnet").map(|_| ())
        } else if matches!(instruction, Instruction::LoadRefModule) {
            self.import_stdlib("pkl:ref").map(|_| ())
        } else if matches!(instruction, Instruction::ReadModuleVersion) {
            self.read_module_version()
        } else if matches!(instruction, Instruction::CheckModuleVersion) {
            self.check_module_version()
        } else if matches!(
            &instruction,
            Instruction::Swap
                | Instruction::BeginCollection { .. }
                | Instruction::EndCollection
                | Instruction::SetCollectionDefault { .. }
                | Instruction::SetCollectionTypeDefault { .. }
                | Instruction::GenericConstructorParent { .. }
                | Instruction::AmendEmpty
                | Instruction::AddCollectionProperty(_)
                | Instruction::AddCollectionElement(_)
                | Instruction::AddCollectionEntry { .. }
                | Instruction::CheckMapSpread
                | Instruction::OpenIterator { .. }
                | Instruction::IteratorNext { .. }
                | Instruction::EnterForScope { .. }
                | Instruction::LeaveForScope
                | Instruction::SpreadMember
                | Instruction::OpenPredicate
                | Instruction::PredicateNext { .. }
                | Instruction::AddPredicateMember(_)
                | Instruction::Subscript { .. }
                | Instruction::SuperSubscript { .. }
                | Instruction::EntryParent { .. }
                | Instruction::EntryDefault
                | Instruction::EntryKey
                | Instruction::MakeList { .. }
                | Instruction::PrepareMapEntry
                | Instruction::PrepareSetElement
                | Instruction::AddSetElement
                | Instruction::PutSetKey
                | Instruction::AddMapEntry
        ) {
            self.collection_instruction(instruction)
        } else if matches!(
            &instruction,
            Instruction::ValidateTypeArguments { .. }
                | Instruction::BuiltinClass(_)
                | Instruction::TestType(_)
                | Instruction::ResolveType(_)
                | Instruction::PrepareTypeArguments { .. }
                | Instruction::ResolvedClass(_)
                | Instruction::ResolvedSupertype { .. }
                | Instruction::ResolvedDefault { .. }
                | Instruction::ResolvedInferredParent { .. }
                | Instruction::ResolveClassType { .. }
                | Instruction::BindLocal { .. }
                | Instruction::CheckType(_)
                | Instruction::CheckTypeIfGenericArgs(_)
        ) {
            self.type_instruction(instruction)
        } else if matches!(
            &instruction,
            Instruction::GetMember(_)
                | Instruction::GetMethod(_)
                | Instruction::GetImplicitCustomProperty(_)
                | Instruction::GetImplicitCustomMethod(_)
                | Instruction::GetConstMember(_)
                | Instruction::GetConstMethod(_)
                | Instruction::GetAmbiguousProperty { .. }
                | Instruction::GetProperty { .. }
                | Instruction::GetMethodProperty { .. }
                | Instruction::GetImplicitProperty(_)
                | Instruction::GetImplicitMethod(_)
                | Instruction::InferPropertyParent
                | Instruction::GetSuperMember(_)
                | Instruction::GetSuperMethod(_)
                | Instruction::GetConstSuperMember(_)
                | Instruction::GetConstSuperMethod(_)
        ) {
            self.member_access_instruction(instruction)
        } else {
            self.step_instruction(instruction)
        };
        if let Some(frame) = self.frames.get_mut(frame_index)
            && frame
                .equality_run
                .as_ref()
                .is_none_or(|run| !run.retries_instruction())
        {
            frame.prepared_hashes = None;
        }
        result
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_dispatch_collection_or_member(
        &mut self,
        frame_block: usize,
        frame_pc: usize,
    ) -> Option<Result<(), RuntimeError>> {
        let instr_ref = &self.program.blocks[frame_block][frame_pc];
        match instr_ref {
            &Instruction::BeginCollection {
                kind,
                has_parent,
                specialized,
            } => Some(self.collection_instruction(Instruction::BeginCollection {
                kind,
                has_parent,
                specialized,
            })),
            Instruction::EndCollection => {
                Some(self.collection_instruction(Instruction::EndCollection))
            }
            Instruction::AddCollectionProperty(member) => {
                let member = (**member).clone();
                Some(self.col_add_property(member))
            }
            Instruction::AddCollectionElement(member) => {
                let member = (**member).clone();
                Some(self.col_add_element(member))
            }
            Instruction::AddCollectionEntry {
                member,
                check_index,
                span,
            } => {
                let member = (**member).clone();
                let check_index = *check_index;
                let span = *span;
                Some(self.col_add_collection_entry_parts(member, check_index, span))
            }
            Instruction::GetMember(name) => {
                Some(self.member_access_instruction(Instruction::GetMember(name.clone())))
            }
            Instruction::GetMethod(name) => {
                Some(self.member_access_instruction(Instruction::GetMethod(name.clone())))
            }
            Instruction::GetProperty {
                name,
                owner_depth,
                local,
            } => Some(self.member_access_instruction(Instruction::GetProperty {
                name: name.clone(),
                owner_depth: *owner_depth,
                local: *local,
            })),
            Instruction::GetMethodProperty {
                name,
                owner_depth,
                local,
            } => Some(
                self.member_access_instruction(Instruction::GetMethodProperty {
                    name: name.clone(),
                    owner_depth: *owner_depth,
                    local: *local,
                }),
            ),
            Instruction::GetImplicitProperty(name) => {
                Some(self.member_access_instruction(Instruction::GetImplicitProperty(name.clone())))
            }
            Instruction::GetImplicitMethod(name) => {
                Some(self.member_access_instruction(Instruction::GetImplicitMethod(name.clone())))
            }
            &Instruction::Subscript { key_span } => {
                Some(self.collection_instruction(Instruction::Subscript { key_span }))
            }
            Instruction::PrepareMapEntry => {
                Some(self.collection_instruction(Instruction::PrepareMapEntry))
            }
            Instruction::AddMapEntry => Some(self.collection_instruction(Instruction::AddMapEntry)),
            &Instruction::MakeList { length } => {
                Some(self.collection_instruction(Instruction::MakeList { length }))
            }
            &Instruction::OpenIterator { nullable, spread } => {
                Some(self.collection_instruction(Instruction::OpenIterator { nullable, spread }))
            }
            &Instruction::IteratorNext { end } => {
                Some(self.collection_instruction(Instruction::IteratorNext { end }))
            }
            &Instruction::EnterForScope { bindings } => {
                Some(self.collection_instruction(Instruction::EnterForScope { bindings }))
            }
            Instruction::LeaveForScope => {
                Some(self.collection_instruction(Instruction::LeaveForScope))
            }
            Instruction::SpreadMember => {
                Some(self.collection_instruction(Instruction::SpreadMember))
            }
            _ => None,
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_dispatch_other_fast(
        &mut self,
        frame_block: usize,
        frame_pc: usize,
    ) -> Option<Result<(), RuntimeError>> {
        let instr_ref = &self.program.blocks[frame_block][frame_pc];
        match instr_ref {
            &Instruction::Return => Some(self.finish_return()),
            &Instruction::MakeInstance { template } => {
                Some(self.step_make_instance(template, false))
            }
            &Instruction::MakeObject {
                template,
                has_parent,
            } => Some(self.step_make_object(template, has_parent)),
            &Instruction::Call { arity, method } => Some(self.step_call_instruction(arity, method)),
            &Instruction::PrepareMethodCall {
                lookup,
                arity,
                after_arguments,
            } => Some(self.prepare_method_call(lookup, arity, after_arguments)),
            &Instruction::BeginConversion(op) => Some(self.begin_conversion(op)),
            &Instruction::ConversionNext { end } => Some(self.conversion_next(end)),
            Instruction::AppendConvertedMember => Some(self.append_converted_member()),
            Instruction::EndConversion => Some(self.end_conversion()),
            &Instruction::CollectionTransformNext { end } => {
                Some(self.collection_transform_next(end))
            }
            &Instruction::CollectionTransformProject { next } => {
                Some(self.collection_transform_project(next))
            }
            &Instruction::CollectionFlatMapNext { end } => Some(self.collection_flat_map_next(end)),
            Instruction::AppendStrictElement => Some(self.append_strict_element()),
            Instruction::EndCollectionTransform => Some(self.end_collection_transform()),
            &Instruction::ObjectLookup(op) => Some(self.object_lookup(op)),
            &Instruction::Primitive(op) => Some(self.primitive(op)),
            Instruction::ResolvedInferredParent { cache: true, .. }
            | Instruction::GenericConstructorParent { cache: true, .. }
                if self
                    .type_parent_defaults
                    .contains_key(&(frame_block, frame_pc)) =>
            {
                let value = self.type_parent_defaults[&(frame_block, frame_pc)].clone();
                self.stack.push(value);
                Some(Ok(()))
            }
            _ => None,
        }
    }

    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_dispatch_fallback(
        &mut self,
        frame_index: usize,
        frame_block: usize,
        frame_pc: usize,
    ) -> Result<(), RuntimeError> {
        let instr_ref = &self.program.blocks[frame_block][frame_pc];
        let is_type_instr = matches!(
            instr_ref,
            Instruction::ResolveType(_)
                | Instruction::ResolvedClass(_)
                | Instruction::ResolvedSupertype { .. }
                | Instruction::BuiltinClass(_)
                | Instruction::BindLocal { .. }
                | Instruction::CheckType(_)
                | Instruction::CheckTypeIfGenericArgs(_)
                | Instruction::TestType(_)
                | Instruction::ResolvedDefault { .. }
                | Instruction::ResolvedInferredParent { .. }
                | Instruction::ValidateTypeArguments { .. }
                | Instruction::GenericConstructorParent { .. }
                | Instruction::SetCollectionTypeDefault { .. }
        );
        let instruction = if is_type_instr {
            Self::clone_type_instruction(instr_ref)
        } else {
            if let Some(result) = self.step_fast_simple_ref(frame_block, frame_pc) {
                if let Some(frame) = self.frames.get_mut(frame_index)
                    && frame
                        .equality_run
                        .as_ref()
                        .is_none_or(|run| !run.retries_instruction())
                {
                    frame.prepared_hashes = None;
                }
                return result;
            }
            self.program.blocks[frame_block][frame_pc].clone()
        };
        self.step_slow_instruction(frame_index, instruction)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step(&mut self) -> Result<(), RuntimeError> {
        if let Some(frame) = self.frames.last_mut() {
            frame.fast_call_frame = false;
            if frame.has_pending_run() && self.step_pending_run()? {
                return Ok(());
            }
        }
        let frame_index = self
            .frames
            .len()
            .checked_sub(1)
            .ok_or_else(|| invalid("missing execution frame"))?;
        let frame = &mut self.frames[frame_index];
        let is_return = if frame.block == usize::MAX {
            frame.pc += 1;
            true
        } else {
            let instr_ref = self
                .program
                .blocks
                .get(frame.block)
                .and_then(|block| block.get(frame.pc))
                .ok_or_else(|| invalid("instruction pointer outside block"))?;
            if matches!(instr_ref, Instruction::Return)
                || (matches!(instr_ref, Instruction::EndFunctionAmendment)
                    && frame.amendment_end == Some(frame.pc))
            {
                frame.pc += 1;
                true
            } else {
                false
            }
        };
        if is_return {
            let result = self.finish_return();
            if let Some(frame) = self.frames.get_mut(frame_index)
                && frame
                    .equality_run
                    .as_ref()
                    .is_none_or(|run| !run.retries_instruction())
            {
                frame.prepared_hashes = None;
            }
            return result;
        }
        let (frame_block, frame_pc) = {
            let frame = &self.frames[frame_index];
            (frame.block, frame.pc)
        };
        if self
            .program
            .blocks
            .get(frame_block)
            .and_then(|block| block.get(frame_pc))
            .is_none()
        {
            return Err(invalid("instruction pointer outside block"));
        }
        self.frames[frame_index].pc = frame_pc + 1;
        if let Some(result) = self
            .step_dispatch_collection_or_member(frame_block, frame_pc)
            .or_else(|| self.step_dispatch_other_fast(frame_block, frame_pc))
        {
            if let Some(frame) = self.frames.get_mut(frame_index)
                && frame
                    .equality_run
                    .as_ref()
                    .is_none_or(|run| !run.retries_instruction())
            {
                frame.prepared_hashes = None;
            }
            return result;
        }
        self.step_dispatch_fallback(frame_index, frame_block, frame_pc)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_get_member_object(
        &mut self,
        receiver: ObjectId,
        name: &PklString,
        method: bool,
        needs_const: bool,
    ) -> Result<(), RuntimeError> {
        if method
            && self.heap.get(receiver)?.collection_kind == crate::heap::CollectionKind::Set
            && name == "contains"
        {
            let function = self.native_reference_method(
                Value::Object(receiver),
                name.as_str().expect("recognized builtin method"),
            );
            self.stack.push(function);
            return Ok(());
        }
        if method
            && self.heap.get(receiver)?.collection_kind == crate::heap::CollectionKind::Map
            && matches!(name.as_str(), Some("containsKey" | "getOrNull"))
        {
            let function = self.native_reference_method(
                Value::Object(receiver),
                name.as_str().expect("recognized builtin method"),
            );
            self.stack.push(function);
            return Ok(());
        }
        if self.reference_member(receiver, name, method)? {
            return Ok(());
        }
        if needs_const {
            self.require_const(receiver, name, false, method)?;
        }
        if !method && self.collection_builtin(receiver, name)? {
            // Builtin collection properties do not force values.
        } else {
            self.force(receiver, receiver, name.clone(), false, true, method)?;
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_get_member_instruction(
        &mut self,
        name: &PklString,
        method: bool,
        needs_const: bool,
    ) -> Result<(), RuntimeError> {
        let receiver = self.pop()?;
        if method {
            self.retire_saturated_method_cache(&receiver, name)?;
        }
        if needs_const && method && name == "ifNonNull" && !matches!(receiver, Value::Object(_)) {
            return Err(Self::non_const_method_error(name));
        }
        if self.any_member(&receiver, name, method)
            || self.class_member(&receiver, name, method)?
            || self.primitive_member(&receiver, name, method)?
        {
            return Ok(());
        }
        if method && name == "encodeToBytes" && matches!(receiver, Value::String(_)) {
            self.string_encode_method(receiver);
            return Ok(());
        }
        if method
            && name == "join"
            && (self.is_list(&receiver)
                || self.is_set(&receiver)
                || matches!(&receiver, Value::Object(id) if self.heap.get(*id)?.collection_kind == crate::heap::CollectionKind::Listing))
        {
            self.collection_join_method(receiver);
            return Ok(());
        }
        if method && self.collection_transform_method(receiver.clone(), name) {
            return Ok(());
        }
        if self.collection_projection_member(receiver.clone(), name, method)? {
            return Ok(());
        }
        if method && name == "repeat" && matches!(receiver, Value::String(_)) {
            self.string_repeat_method(receiver);
        } else if method
            && name == "getClass"
            && (!matches!(receiver, Value::Object(id) if self.heap.object_class(id)?.is_some()))
        {
            let function = self.native_reference_method(receiver, "getClass");
            self.stack.push(function);
        } else if matches!(receiver, Value::Function(_)) && method && name == "apply" {
            self.stack.push(receiver);
        } else if method
            && name == "toString"
            && (receiver.as_object().is_err()
                || self.is_map(&receiver)
                || self.is_set(&receiver)
                || self.is_list(&receiver))
        {
            let function = self.native_reference_method(receiver, "scalarToString");
            self.stack.push(function);
        } else if matches!(
            receiver,
            Value::Function(_)
                | Value::DataSize(_)
                | Value::Duration(_)
                | Value::IntSeq(_)
                | Value::Bytes(_)
        ) || receiver.as_object().is_err()
        {
            if let Some(error) = self.step_member_scalar_errors(&receiver, name, method, true)? {
                return Err(error);
            }
            let _ = receiver.as_object()?;
        } else {
            let receiver = receiver.as_object()?;
            self.step_get_member_object(receiver, name, method, needs_const)?;
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_member_scalar_errors(
        &self,
        receiver: &Value,
        name: &PklString,
        method: bool,
        include_function: bool,
    ) -> Result<Option<RuntimeError>, RuntimeError> {
        if include_function && matches!(receiver, Value::Function(_)) {
            return Ok(Some(self.function_member_error(receiver, name, method)?));
        }
        if matches!(receiver, Value::DataSize(_)) {
            return Ok(Some(self.data_size_member_error(name, method)));
        }
        if matches!(receiver, Value::Duration(_)) {
            return Ok(Some(self.duration_member_error(name, method)));
        }
        if matches!(receiver, Value::IntSeq(_)) {
            return Ok(Some(self.int_seq_member_error(name, method)));
        }
        if matches!(receiver, Value::Bytes(_)) {
            return Ok(Some(self.bytes_member_error(name, method)));
        }
        Ok(self.scalar_member_error(receiver, name, method))
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_infer_property_parent(&mut self) -> Result<(), RuntimeError> {
        let scope = self.scope(0)?;
        let name = self
            .frames
            .last()
            .and_then(|frame| frame.force.as_ref())
            .ok_or_else(|| invalid("property parent outside member"))?
            .name
            .clone();
        if !self.heap.get(scope.owner)?.is_module
            && !collections::is_typed_class(&self.heap, scope.owner)?
        {
            let kind = self.heap.get(scope.owner)?.collection_kind;
            if name == "default"
                && matches!(
                    kind,
                    crate::heap::CollectionKind::Listing | crate::heap::CollectionKind::Mapping
                )
            {
                let class =
                    self.canonical_builtin_class(if kind == crate::heap::CollectionKind::Listing {
                        classes::BuiltinClass::Listing
                    } else {
                        classes::BuiltinClass::Mapping
                    });
                let prototype = self.heap.get_class(class)?.prototype;
                self.force(prototype, prototype, name, false, true, false)?;
            } else {
                let empty = self.empty_object(crate::heap::CollectionKind::Dynamic);
                self.stack.push(Value::Object(empty));
            }
            return Ok(());
        }
        let mut prototype = Some(scope.owner);
        while let Some(owner) = prototype {
            let object = self.heap.get(owner)?;
            if object.class_definition.is_some() {
                break;
            }
            prototype = object.parent;
        }
        if let Some(prototype) = prototype
            && prototype != scope.owner
        {
            let depth = self.frames.len();
            self.force(prototype, prototype, name, false, true, false)?;
            if self.frames.len() > depth {
                self.frames
                    .last_mut()
                    .expect("prototype read")
                    .force
                    .as_mut()
                    .expect("property force")
                    .skip_typecheck = true;
            }
        } else if prototype.is_some() {
            let mut owner = prototype;
            let mut annotation = None;
            while let Some(id) = owner {
                let object = self.heap.get(id)?;
                if let Some(member) = object.members.iter().find(|member| {
                    !member.entry
                        && !member.local
                        && !member.method
                        && member.name == name
                        && member.ty.is_some()
                }) {
                    let origin = self.program.metadata.get(member.code).and_then(|metadata| {
                        member.type_span.map(|span| RuntimeFrame {
                            anonymous: false,
                            source: metadata.source.clone(),
                            span,
                            member: metadata.member.concat(&".default".into()),
                        })
                    });
                    annotation = Some((member.ty.clone().expect("property type"), origin));
                    break;
                }
                owner = object.parent;
            }
            if let Some((ty, origin)) = annotation
                && !matches!(ty.resolved(), TypeCheck::Unknown)
            {
                let frame = self.frames.last_mut().expect("property default frame");
                let ty = ty.substituted(&frame.environment)?;
                frame.generic_default = Some(Box::new(
                    generics::GenericDefaultRun::inferred_parent(ty, origin, None),
                ));
            } else {
                let empty = self.empty_object(crate::heap::CollectionKind::Dynamic);
                self.stack.push(Value::Object(empty));
            }
        } else {
            let empty = self.empty_object(crate::heap::CollectionKind::Dynamic);
            self.stack.push(Value::Object(empty));
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_get_super_member(
        &mut self,
        name: &PklString,
        method: bool,
        needs_const: bool,
    ) -> Result<(), RuntimeError> {
        let scope = self.scope(0)?;
        let parent = self.heap.get(scope.owner)?.parent;
        if !method {
            let mut owner = parent;
            let mut found = false;
            while let Some(id) = owner {
                let object = self.heap.get(id)?;
                if object.members.iter().any(|member| {
                    !member.entry && !member.local && !member.method && member.name == *name
                }) {
                    found = true;
                    break;
                }
                owner = object.parent;
            }
            if !found {
                self.stack
                    .push(Value::Object(self.heap.allocate(Object::default())));
                return Ok(());
            }
        }
        let parent = parent
            .ok_or_else(|| RuntimeError::new(ErrorKind::MissingMember, "super has no parent"))?;
        if needs_const {
            self.require_const(parent, name, false, method)?;
        }
        // Java ReadSuperPropertyNode deliberately does not memoize super calls.
        self.force(scope.receiver, parent, name.clone(), false, false, method)?;
        Ok(())
    }

    #[inline(never)]
    fn member_access_instruction(&mut self, instruction: Instruction) -> Result<(), RuntimeError> {
        match instruction {
            Instruction::GetMember(ref name)
            | Instruction::GetMethod(ref name)
            | Instruction::GetImplicitCustomProperty(ref name)
            | Instruction::GetImplicitCustomMethod(ref name)
            | Instruction::GetConstMember(ref name)
            | Instruction::GetConstMethod(ref name) => {
                let method = matches!(
                    instruction,
                    Instruction::GetMethod(_)
                        | Instruction::GetImplicitCustomMethod(_)
                        | Instruction::GetConstMethod(_)
                );
                let needs_const = matches!(
                    instruction,
                    Instruction::GetConstMember(_) | Instruction::GetConstMethod(_)
                );
                self.step_get_member_instruction(name, method, needs_const)?;
            }
            Instruction::GetAmbiguousProperty {
                ref name,
                owner_depth,
                needs_const,
            } => {
                self.read_ambiguous_property(name.clone(), owner_depth, needs_const)?;
            }
            Instruction::GetProperty {
                ref name,
                owner_depth,
                local,
            }
            | Instruction::GetMethodProperty {
                ref name,
                owner_depth,
                local,
            } => {
                let method = matches!(instruction, Instruction::GetMethodProperty { .. });
                let scope = self.scope(owner_depth)?;
                if method {
                    self.retire_saturated_method_cache(&Value::Object(scope.receiver), name)?;
                }
                let frame = self.frames.last().expect("active frame");
                let resolved = if local && !method {
                    frame
                        .environment
                        .executable_owner
                        .or_else(|| self.executable_roots.get(&frame.block).copied())
                        .map(|owner| self.heap.resolved_local(owner, (frame.block, frame.pc - 1)))
                        .transpose()?
                        .flatten()
                } else {
                    None
                };
                self.force_key_mode_prepared(
                    scope.receiver,
                    if local { scope.owner } else { scope.receiver },
                    name.clone(),
                    local,
                    true,
                    method,
                    false,
                    false,
                    false,
                    resolved,
                )?;
            }
            Instruction::GetImplicitProperty(ref name)
            | Instruction::GetImplicitMethod(ref name) => {
                let method = matches!(instruction, Instruction::GetImplicitMethod(_));
                let receiver = self.this_receiver()?;
                if method {
                    self.retire_saturated_method_cache(&receiver, name)?;
                }
                if self.any_member(&receiver, name, method)
                    || self.class_member(&receiver, name, method)?
                    || self.primitive_member(&receiver, name, method)?
                {
                    return Ok(());
                }
                if method
                    && name == "join"
                    && (self.is_list(&receiver)
                        || self.is_set(&receiver)
                        || matches!(&receiver, Value::Object(id) if self.heap.get(*id)?.collection_kind == crate::heap::CollectionKind::Listing))
                {
                    self.collection_join_method(receiver);
                    return Ok(());
                }
                if receiver.as_object().is_err()
                    && let Some(error) =
                        self.step_member_scalar_errors(&receiver, name, method, false)?
                {
                    return Err(error);
                }
                let receiver = receiver.as_object()?;
                if method || !self.collection_builtin(receiver, name)? {
                    self.force(receiver, receiver, name.clone(), false, true, method)?;
                }
            }
            Instruction::InferPropertyParent => self.step_infer_property_parent()?,
            Instruction::GetSuperMember(ref name)
            | Instruction::GetSuperMethod(ref name)
            | Instruction::GetConstSuperMember(ref name)
            | Instruction::GetConstSuperMethod(ref name) => {
                let method = matches!(
                    instruction,
                    Instruction::GetSuperMethod(_) | Instruction::GetConstSuperMethod(_)
                );
                let needs_const = matches!(
                    instruction,
                    Instruction::GetConstSuperMember(_) | Instruction::GetConstSuperMethod(_)
                );
                self.step_get_super_member(name, method, needs_const)?;
            }
            _ => unreachable!("member access instruction called with non-member instruction"),
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_call_instruction(&mut self, arity: usize, method: bool) -> Result<(), RuntimeError> {
        let base = self.frames.last().expect("active frame").base;
        if self.stack.len().saturating_sub(base) < arity.saturating_add(1) {
            return Err(invalid("call operand stack underflow"));
        }
        let arguments = self.stack.split_off(self.stack.len() - arity);
        let Value::Function(id) = self.pop()? else {
            return Err(RuntimeError::new(ErrorKind::Type, "value is not callable"));
        };
        self.invoke_function(id, arguments, method)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_call_with_active_instruction(
        &mut self,
        arity: usize,
        method: bool,
    ) -> Result<(), RuntimeError> {
        let active = self
            .frames
            .last_mut()
            .expect("active frame")
            .active_method_calls
            .pop();
        let base = self.frames.last().expect("active frame").base;
        if self.stack.len().saturating_sub(base) < arity.saturating_add(1) {
            return Err(invalid("call operand stack underflow"));
        }
        let arguments = self.stack.split_off(self.stack.len() - arity);
        let Value::Function(id) = self.pop()? else {
            return Err(RuntimeError::new(ErrorKind::Type, "value is not callable"));
        };
        self.invoke_function_with_type_args(id, arguments, method, active.and_then(|a| a.type_args))
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_load_outer_instruction(&mut self) -> Result<(), RuntimeError> {
        let frame = self.frames.last().expect("active frame");
        if let Some(value) = frame.environment.outer_value.clone() {
            self.stack.push(value);
            return Ok(());
        }
        let depth = usize::from(!frame.lambda);
        let scope = frame.environment.scopes.get(depth).ok_or_else(|| {
            RuntimeError::new(
                ErrorKind::MissingMember,
                "Top-level scope does not have an outer scope.",
            )
        })?;
        self.stack.push(Value::Object(scope.receiver));
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_jump_if_false_instruction(&mut self, target: usize) -> Result<(), RuntimeError> {
        match self.pop()? {
            Value::Bool(false) => self.jump(target),
            Value::Bool(true) => Ok(()),
            value => Err(type_error(
                &TypeCheck::Boolean,
                &value,
                &self.program.module_name,
                &self.heap,
            )?),
        }
    }

    /// Keep the large general dispatch frame out of collection and continuation
    /// calls; their independent bounded stacks are exercised at 256 KiB.
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_instruction(&mut self, instruction: Instruction) -> Result<(), RuntimeError> {
        match instruction {
            Instruction::ValidateTypeArguments { .. }
            | Instruction::BuiltinClass(_)
            | Instruction::TestType(_)
            | Instruction::ResolveType(_)
            | Instruction::PrepareTypeArguments { .. }
            | Instruction::ResolvedClass(_)
            | Instruction::ResolvedSupertype { .. }
            | Instruction::ResolvedDefault { .. }
            | Instruction::ResolvedInferredParent { .. }
            | Instruction::ResolveClassType { .. }
            | Instruction::BindLocal { .. }
            | Instruction::CheckType(_) => {
                unreachable!("type instruction uses its bounded dispatcher")
            }
            Instruction::ReadModuleVersion | Instruction::CheckModuleVersion => {
                unreachable!("module version instruction uses its bounded dispatcher")
            }
            Instruction::LoadBaseModule
            | Instruction::LoadRefModule
            | Instruction::LoadJsonnetModule
            | Instruction::LoadXmlModule
            | Instruction::LoadProtobufModule
            | Instruction::LoadPklBinaryModule => {
                unreachable!("bundled module preparation is dispatched before this frame")
            }
            Instruction::GetMember(_)
            | Instruction::GetMethod(_)
            | Instruction::GetImplicitCustomProperty(_)
            | Instruction::GetImplicitCustomMethod(_)
            | Instruction::GetConstMember(_)
            | Instruction::GetConstMethod(_)
            | Instruction::GetAmbiguousProperty { .. }
            | Instruction::GetProperty { .. }
            | Instruction::GetMethodProperty { .. }
            | Instruction::GetImplicitProperty(_)
            | Instruction::GetImplicitMethod(_)
            | Instruction::InferPropertyParent
            | Instruction::GetSuperMember(_)
            | Instruction::GetSuperMethod(_)
            | Instruction::GetConstSuperMember(_)
            | Instruction::GetConstSuperMethod(_) => {
                unreachable!("member access instruction uses its bounded dispatcher")
            }
            Instruction::Return => {
                unreachable!("Return instruction uses its bounded dispatcher")
            }
            Instruction::Swap
            | Instruction::BeginCollection { .. }
            | Instruction::EndCollection
            | Instruction::SetCollectionDefault { .. }
            | Instruction::SetCollectionTypeDefault { .. }
            | Instruction::GenericConstructorParent { .. }
            | Instruction::AmendEmpty
            | Instruction::AddCollectionProperty(_)
            | Instruction::AddCollectionElement(_)
            | Instruction::AddCollectionEntry { .. }
            | Instruction::CheckMapSpread
            | Instruction::OpenIterator { .. }
            | Instruction::IteratorNext { .. }
            | Instruction::EnterForScope { .. }
            | Instruction::LeaveForScope
            | Instruction::SpreadMember
            | Instruction::OpenPredicate
            | Instruction::PredicateNext { .. }
            | Instruction::AddPredicateMember(_)
            | Instruction::Subscript { .. }
            | Instruction::SuperSubscript { .. }
            | Instruction::EntryParent { .. }
            | Instruction::EntryDefault
            | Instruction::EntryKey
            | Instruction::MakeList { .. }
            | Instruction::PrepareMapEntry
            | Instruction::PrepareSetElement
            | Instruction::AddSetElement
            | Instruction::PutSetKey
            | Instruction::AddMapEntry => {
                return Err(invalid("collection instruction bypassed scheduler"));
            }
            Instruction::Constant(value) => self.stack.push(value),
            Instruction::WrapNullableDefault { defined } => {
                let default = if defined { Some(self.pop()?) } else { None };
                self.stack.push(self.heap.allocate_null(default));
            }
            Instruction::StripNullDefault => {
                if self.stack.last().is_some_and(Value::is_null) {
                    *self.stack.last_mut().expect("null value") = Value::Null;
                }
            }
            Instruction::Input(index) => self.stack.push(
                self.inputs
                    .get(index)
                    .cloned()
                    .ok_or_else(|| invalid("missing input"))?,
            ),
            Instruction::StoreLocal(depth) => {
                let value = self.pop()?;
                let locals = &mut self
                    .frames
                    .last_mut()
                    .expect("active frame")
                    .environment
                    .locals;
                let index = locals
                    .len()
                    .checked_sub(depth + 1)
                    .ok_or_else(|| invalid("invalid local slot"))?;
                locals[index] = value;
            }
            Instruction::LoadLocal(depth) => {
                let locals = &self.frames.last().expect("active frame").environment.locals;
                let offset = depth
                    .checked_add(1)
                    .ok_or_else(|| invalid("invalid lexical binding"))?;
                let index = locals
                    .len()
                    .checked_sub(offset)
                    .ok_or_else(|| invalid("invalid lexical binding"))?;
                self.stack.push(locals[index].clone());
            }
            Instruction::PushLocal => {
                let value = self.pop()?;
                self.bind_local(None, identity::SlotPolicy::Adaptive, value)?;
            }
            Instruction::PopLocal => {
                let frame = self.frames.last_mut().expect("active frame");
                frame
                    .environment
                    .copy_locals
                    .remove(&frame.environment.locals.len().saturating_sub(1));
                frame
                    .environment
                    .local_owners
                    .remove(&frame.environment.locals.len().saturating_sub(1));
                if frame.environment.locals.pop().is_none() {
                    return Err(invalid("lexical stack underflow"));
                }
            }
            Instruction::LoadThis => {
                let receiver = self.this_receiver()?;
                self.stack.push(receiver);
            }
            Instruction::LoadCustomThis => {
                let slot = self
                    .frames
                    .last()
                    .expect("active frame")
                    .environment
                    .custom_this
                    .ok_or_else(|| invalid("missing custom receiver slot"))?;
                self.stack.push(
                    self.heap
                        .custom_this(slot)?
                        .ok_or_else(|| invalid("missing custom receiver"))?,
                );
            }
            Instruction::LoadOuter => self.step_load_outer_instruction()?,
            Instruction::LoadModule => {
                let scope = self
                    .frames
                    .last()
                    .expect("active frame")
                    .environment
                    .scopes
                    .last()
                    .ok_or_else(|| invalid("missing module scope"))?;
                self.stack.push(Value::Object(scope.receiver));
            }
            Instruction::ObserveNativeLiteral { span, rendered } => {
                if self.active_type_trackers != 0 {
                    self.observe_native_literal(span, *rendered);
                }
            }
            Instruction::Observe(span) => {
                if self.active_type_trackers == 0 {
                    return Ok(());
                }
                let value = self
                    .stack
                    .last()
                    .cloned()
                    .ok_or_else(|| invalid("missing observed value"))?;
                self.observe(span, value);
            }
            Instruction::NonNull => {
                let value = self.pop()?;
                if value.is_null() {
                    return Err(RuntimeError::new(
                        ErrorKind::Type,
                        "Expected a non-null value, but got `null`.",
                    ));
                }
                self.stack.push(value);
            }
            Instruction::PrepareMethodCall {
                lookup,
                arity,
                after_arguments,
            } => {
                self.prepare_method_call(lookup, arity, after_arguments)?;
            }
            Instruction::ObjectLookup(operation) => self.object_lookup(operation)?,
            Instruction::Primitive(operation) => self.primitive(operation)?,
            Instruction::CheckInterpolate
                if matches!(self.stack.last(), Some(Value::String(_) | Value::Int(_))) => {}
            Instruction::FinishInterpolation(count) => {
                finish_interpolation_on_stack(&mut self.stack, count, &mut self.scratch_utf8)?;
            }
            Instruction::CheckInterpolate | Instruction::ToString => {
                self.step_to_string()?;
            }
            Instruction::JumpIfNull(target) => {
                if self.pop()?.is_null() {
                    self.jump(target)?;
                }
            }
            Instruction::JumpIfNotNull(target) => {
                if !self.pop()?.is_null() {
                    self.jump(target)?;
                }
            }
            Instruction::Jump(target) => {
                self.jump(target)?;
            }
            Instruction::JumpIfFalse(target) => self.step_jump_if_false_instruction(target)?,
            Instruction::MakeInstance { template }
            | Instruction::MakeBuiltinInstance { template } => {
                self.step_make_instance(
                    template,
                    matches!(instruction, Instruction::MakeBuiltinInstance { .. }),
                )?;
            }
            Instruction::MakeObject {
                template,
                has_parent,
            } => self.step_make_object(template, has_parent)?,
            Instruction::MakeFunction {
                block,
                arity,
                method,
                capture_custom_this,
            } => {
                self.step_make_function(block, arity, method, capture_custom_this)?;
            }
            Instruction::Call { arity, method } => self.step_call_instruction(arity, method)?,
            Instruction::PushActiveMethodCall {
                method_on_stack,
                type_args,
            } => {
                self.step_push_active_method_call(method_on_stack, type_args)?;
            }
            Instruction::PopActiveMethodCall => {
                self.frames
                    .last_mut()
                    .expect("active frame")
                    .active_method_calls
                    .pop();
            }
            Instruction::CallWithActive { arity, method } => {
                self.step_call_with_active_instruction(arity, method)?;
            }
            Instruction::InferMethodArgumentParent(arg_index) => {
                self.step_infer_method_argument_parent(arg_index)?;
            }
            Instruction::EmitModuleWarning(warning) => {
                self.step_emit_module_warning(*warning)?;
            }
            Instruction::Duplicate => {
                let value = self.pop()?;
                self.stack.push(value.clone());
                self.stack.push(value);
            }
            Instruction::RotateStackRight(length) => {
                let start = self
                    .stack
                    .len()
                    .checked_sub(length)
                    .ok_or_else(|| invalid("lexical call stack operands"))?;
                self.stack[start..].rotate_right(1);
            }
            Instruction::Pop => {
                self.pop()?;
            }
            Instruction::Negate
            | Instruction::Not
            | Instruction::CheckBoolean
            | Instruction::AddIntConstant(_)
            | Instruction::Equal
            | Instruction::NotEqual
            | Instruction::Add
            | Instruction::Subtract
            | Instruction::Multiply
            | Instruction::Divide
            | Instruction::Less
            | Instruction::LessEqual
            | Instruction::Greater
            | Instruction::GreaterEqual
            | Instruction::IntegerDivide
            | Instruction::Remainder
            | Instruction::Power => self.step_instruction_arithmetic(instruction)?,
            Instruction::PublishModuleMember { .. }
            | Instruction::FinishModule
            | Instruction::CheckAnnotationClass
            | Instruction::AppendAnnotation
            | Instruction::BeginMemberAnnotations
            | Instruction::InitializeDeprecation
            | Instruction::StoreDeprecation
            | Instruction::PublishMemberAnnotations { .. }
            | Instruction::PublishAnnotatedClassMember { .. }
            | Instruction::BeginTypeAlias { .. }
            | Instruction::FinishTypeAlias
            | Instruction::CheckTypeAliasInitialized
            | Instruction::BuiltinTypeAlias(_)
            | Instruction::BeginClass { .. }
            | Instruction::SetClassParent
            | Instruction::SetDefaultClassParent
            | Instruction::PublishClassMember { .. }
            | Instruction::FinishClass
            | Instruction::DefaultClassInstance
            | Instruction::BeginObjectMethodSignature
            | Instruction::EndObjectMethodSignature
            | Instruction::RequireConstProperty { .. }
            | Instruction::Fail(_)
            | Instruction::Undefined(_)
            | Instruction::AbstractMember { .. }
            | Instruction::Unsupported(_) => self.step_instruction_declarations(instruction)?,
            other => self.step_instruction_cold_ops(other)?,
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_instruction_arithmetic(
        &mut self,
        instruction: Instruction,
    ) -> Result<(), RuntimeError> {
        match instruction {
            Instruction::Negate => {
                let value = match self.pop()? {
                    Value::Int(value) => Value::Int(
                        crate::numeric::subtract(0, *value)
                            .map_err(numeric_error)?
                            .into(),
                    ),
                    Value::Float(value) => Value::Float((-value.get()).into()),
                    Value::Duration(value) => Value::Duration(crate::duration::Duration::new(
                        -value.value(),
                        value.unit(),
                    )),
                    Value::DataSize(value) => Value::DataSize(crate::data_size::DataSize::new(
                        -value.value(),
                        value.unit(),
                    )),
                    value => return Err(unary_error("-", &value)),
                };
                self.stack.push(value);
            }
            Instruction::Not => {
                let operand = self.pop()?;
                let Value::Bool(value) = operand else {
                    return Err(unary_error("!", &operand));
                };
                self.stack.push(Value::Bool(!value));
            }
            Instruction::CheckBoolean => {
                let value = self.pop()?;
                if !matches!(value, Value::Bool(_)) {
                    return Err(RuntimeError::new(
                        ErrorKind::Type,
                        "logical operand must be Boolean",
                    ));
                }
                self.stack.push(value);
            }
            Instruction::AddIntConstant(right) => {
                let left = self.pop()?;
                let value = match left {
                    Value::Int(left) => Value::Int(
                        crate::numeric::add(*left, right)
                            .map_err(numeric_error)?
                            .into(),
                    ),
                    Value::Float(left) => Value::Float((left.get() + right as f64).into()),
                    left => {
                        return Err(binary_error(
                            "+",
                            &left,
                            &Value::Int(right.into()),
                            &self.heap,
                            &self.program.module_name,
                        )?);
                    }
                };
                self.stack.push(value);
            }
            Instruction::Equal | Instruction::NotEqual => {
                let right = self.pop()?;
                let left = self.pop()?;
                if matches!((&left, &right), (Value::Object(_), Value::Object(_))) {
                    self.begin_equality(left, right, matches!(instruction, Instruction::NotEqual));
                } else {
                    self.stack.push(binary(
                        &instruction,
                        left,
                        right,
                        &self.heap,
                        &self.program.module_name,
                    )?);
                }
            }
            Instruction::Add
            | Instruction::Subtract
            | Instruction::Multiply
            | Instruction::Divide
            | Instruction::Less
            | Instruction::LessEqual
            | Instruction::Greater
            | Instruction::GreaterEqual
            | Instruction::IntegerDivide
            | Instruction::Remainder
            | Instruction::Power => {
                if matches!(instruction, Instruction::Add)
                    && self
                        .frames
                        .last()
                        .is_some_and(|frame| frame.collection_addition.is_some())
                {
                    return self.step_collection_addition();
                }
                let right = self.pop()?;
                let left = self.pop()?;
                if matches!(instruction, Instruction::Add)
                    && self.begin_collection_addition(&left, &right)?
                {
                    return Ok(());
                }
                self.stack.push(binary(
                    &instruction,
                    left,
                    right,
                    &self.heap,
                    &self.program.module_name,
                )?);
            }
            _ => unreachable!("step_instruction_arithmetic"),
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_make_function(
        &mut self,
        block: usize,
        arity: usize,
        method: bool,
        capture_custom_this: bool,
    ) -> Result<(), RuntimeError> {
        if self.program.blocks.get(block).is_none() {
            return Err(invalid("invalid function block"));
        }
        let mut environment = self
            .frames
            .last()
            .expect("active frame")
            .environment
            .clone();
        if let Some(parent) = environment.executable_owner {
            let frame = self.frames.last().expect("active frame");
            environment.executable_owner = Some(self.heap.executable_child(
                parent,
                ExecutionSite::Function {
                    block: frame.block,
                    instruction: frame.pc - 1,
                },
            )?);
        }
        let captured_this = if capture_custom_this {
            let slot = environment
                .custom_this
                .ok_or_else(|| invalid("missing captured receiver slot"))?;
            self.heap.custom_this(slot)?
        } else {
            None
        };
        let method_declaration = method
            .then(|| {
                self.frames
                    .last()
                    .and_then(|frame| frame.force.as_ref().map(|force| (force.owner, frame.block)))
            })
            .flatten();
        let id = self.heap.allocate_function(
            Function {
                block,
                arity,
                method,
                captured_this,
            },
            method_declaration,
            environment,
        );
        self.stack.push(Value::Function(id));
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_instruction_declarations(
        &mut self,
        instruction: Instruction,
    ) -> Result<(), RuntimeError> {
        match instruction {
            Instruction::PublishModuleMember { code } => {
                let owner = self
                    .stack
                    .last()
                    .ok_or_else(|| invalid("missing module"))?
                    .as_object()?;
                let unit = self
                    .heap
                    .get(owner)?
                    .module_unit
                    .ok_or_else(|| invalid("missing module unit"))?;
                let template = self.program.units[unit.0 as usize].template;
                let member = self.program.objects[template]
                    .iter()
                    .find(|m| m.code == code)
                    .ok_or_else(|| invalid("missing module declaration"))?
                    .clone();
                if self.program.units[unit.0 as usize].mode == modules::ModuleMode::Extends
                    && let Some(parent) = self.heap.get(owner)?.parent
                {
                    self.validate_class_override(parent, &member)?;
                }
                let object = self.heap.get_mut(owner)?;
                if object.cold_mut().published_module_members.insert(code) {
                    object.members.push(member);
                }
            }
            Instruction::FinishModule => {
                let owner = self
                    .stack
                    .last()
                    .ok_or_else(|| invalid("missing module"))?
                    .as_object()?;
                let object = self.heap.get_mut(owner)?;
                let has_class = object.class_definition.is_some();
                if let Some(cold) = object.cold_opt_mut() {
                    cold.module_initializing = false;
                    cold.class_initializing = false;
                }
                if has_class {
                    self.end_class_init()?;
                }
            }
            Instruction::CheckAnnotationClass => {
                let Some(Value::Class(id)) = self.stack.last().cloned() else {
                    return Err(RuntimeError::new(
                        ErrorKind::Type,
                        "Expected an annotation class.",
                    ));
                };
                let expected = self.canonical_builtin_class(classes::BuiltinClass::Ordinary(
                    annotations::ANNOTATION_ID,
                ));
                let valid = self.heap.is_subclass(id, expected);
                if !valid {
                    return Err(RuntimeError::new(
                        ErrorKind::Type,
                        "Expected an annotation class.",
                    ));
                }
            }
            Instruction::AppendAnnotation => self.append_annotation()?,
            Instruction::BeginMemberAnnotations => {
                let id = self.heap.allocate(Object::default());
                self.stack.push(Value::Object(id));
            }
            Instruction::InitializeDeprecation => self.initialize_deprecation()?,
            Instruction::StoreDeprecation => self.store_deprecation()?,
            Instruction::PublishMemberAnnotations { code } => {
                self.publish_member_annotations(code)?
            }
            Instruction::PublishAnnotatedClassMember { template, index } => {
                let annotations = self.pop()?.as_object()?;
                let owner = self.heap.declaration_object(
                    self.stack
                        .last()
                        .ok_or_else(|| invalid("missing annotation owner"))?,
                )?;
                let member = self
                    .program
                    .objects
                    .get(template)
                    .and_then(|members| members.get(index))
                    .ok_or_else(|| invalid("missing annotated class member"))?
                    .clone();
                if let Some(parent) = self.heap.get(owner)?.parent {
                    self.validate_class_override(parent, &member)?;
                }
                self.publish_annotations(owner, annotations, member.code)?;
                self.heap.get_mut(owner)?.members.push(member);
            }
            Instruction::BeginTypeAlias {
                declaration,
                name,
                end,
            } => {
                if let Some(id) = self.alias_singletons.get(&declaration).copied() {
                    self.stack.push(Value::TypeAlias(id));
                    self.frames.last_mut().expect("active frame").pc = end;
                } else {
                    let environment = self
                        .frames
                        .last()
                        .expect("active frame")
                        .environment
                        .clone();
                    let name = self.current_module_name().concat(&name);
                    let id = self.heap.allocate(Object {
                        cold: Some(Box::new(crate::heap::ObjectCold {
                            type_alias: Some(name),
                            type_alias_declaration: Some(declaration),
                            declaration_code: self.frames.last().map(|frame| frame.block),
                            ..crate::heap::ObjectCold::default()
                        })),
                        environment,
                        ..Object::default()
                    });
                    Arc::make_mut(&mut self.alias_singletons).insert(declaration, id);
                    self.frames
                        .last_mut()
                        .expect("active frame")
                        .initializing_alias = Some(declaration);
                    self.declaration_roots_dirty = true;
                    self.stack.push(Value::TypeAlias(id));
                }
            }
            Instruction::FinishTypeAlias => {
                let Some(Value::TypeAlias(id)) = self.stack.last().cloned() else {
                    return Err(invalid("missing alias initialization target"));
                };
                self.heap.get_mut(id)?.cold_mut().type_alias_initialized = true;
                if let Some(frame) = self.frames.last_mut() {
                    frame.initializing_alias = None;
                }
            }
            Instruction::CheckTypeAliasInitialized => {
                let Value::TypeAlias(id) = self.pop()? else {
                    return Err(invalid("missing alias type"));
                };
                if !self.heap.get(id)?.type_alias_initialized() {
                    return Err(RuntimeError::new(
                        ErrorKind::Cycle,
                        "Type alias definitions must not be cyclic.",
                    ));
                }
            }
            Instruction::BuiltinTypeAlias(name) => {
                let id = self.heap.find_type_alias(&name).unwrap_or_else(|| {
                    self.heap.allocate(Object {
                        cold: Some(Box::new(crate::heap::ObjectCold {
                            type_alias: Some(name),
                            type_alias_initialized: true,
                            ..crate::heap::ObjectCold::default()
                        })),
                        ..Object::default()
                    })
                });
                self.stack.push(Value::TypeAlias(id));
            }
            Instruction::RequireConstProperty {
                name,
                owner_depth,
                local,
                method,
            } => {
                let scope = self.scope(owner_depth)?;
                if local && !method {
                    let owner = self.current_executable()?;
                    let frame = self.frames.last().expect("active frame");
                    let site = (frame.block, frame.pc);
                    if self.heap.resolved_local(owner, site)?.is_none() {
                        let member = self
                            .heap
                            .get(scope.owner)?
                            .members
                            .iter()
                            .find(|member| {
                                member.name == name
                                    && member.local
                                    && !member.method
                                    && !member.entry
                            })
                            .cloned();
                        if let Some(member) = member {
                            self.heap.publish_local(owner, site, member)?;
                            self.require_const(scope.owner, &name, true, false)?;
                        }
                    }
                } else {
                    self.require_const(
                        if local { scope.owner } else { scope.receiver },
                        &name,
                        local,
                        method,
                    )?;
                }
            }
            Instruction::Fail(error) => return Err(*error),
            Instruction::Undefined(name) => {
                return Err(RuntimeError::new(
                    ErrorKind::MissingMember,
                    PklString::from("Tried to read property `")
                        .concat(&name)
                        .concat(&"` but its value is undefined.".into()),
                )
                .undefined());
            }
            Instruction::AbstractMember { name, method } => {
                let kind = if method { "method" } else { "property" };
                return Err(RuntimeError::new(
                    ErrorKind::Type,
                    PklString::from(format!("Cannot invoke abstract {kind} `"))
                        .concat(self.current_module_name())
                        .concat(&name)
                        .concat(&"`.".into()),
                ));
            }
            Instruction::Unsupported(message) => {
                return Err(RuntimeError::new(ErrorKind::Unsupported, message));
            }
            Instruction::BeginClass { .. } => self.step_begin_class(instruction)?,
            Instruction::SetClassParent => self.step_set_class_parent()?,
            Instruction::SetDefaultClassParent => {
                let Some(Value::Class(id)) = self.stack.last().cloned() else {
                    return Err(invalid("missing class initialization target"));
                };
                let parent = self.canonical_builtin_class(classes::BuiltinClass::Typed);
                self.heap.link_superclass(id, Some(parent))?;
            }
            Instruction::PublishClassMember { template, index } => {
                let Some(Value::Class(id)) = self.stack.last().cloned() else {
                    return Err(invalid("missing class initialization target"));
                };
                let member = self
                    .program
                    .objects
                    .get(template)
                    .and_then(|members| members.get(index))
                    .ok_or_else(|| invalid("missing class member"))?
                    .clone();
                let prototype = self.heap.get_class(id)?.prototype;
                if let Some(parent) = self.heap.get(prototype)?.parent {
                    self.validate_class_override(parent, &member)?;
                }
                self.heap.get_mut(prototype)?.members.push(member);
            }
            Instruction::FinishClass => {
                let Some(Value::Class(id)) = self.stack.last().cloned() else {
                    return Err(invalid("missing class initialization target"));
                };
                let prototype = self.heap.get_class(id)?.prototype;
                if let Some(cold) = self.heap.get_mut(prototype)?.cold_opt_mut() {
                    cold.class_initializing = false;
                }
                self.end_class_init()?;
            }
            Instruction::DefaultClassInstance => {
                let Value::Class(id) = self.pop()? else {
                    return Err(RuntimeError::new(ErrorKind::Type, "Expected a class."));
                };
                let id = self.heap.get_class(id)?.prototype;
                if self
                    .heap
                    .get(id)?
                    .class_definition
                    .as_ref()
                    .is_none_or(|class| class.abstract_)
                {
                    return Err(RuntimeError::new(
                        ErrorKind::Type,
                        "Abstract class has no default value.",
                    ));
                }
                self.stack.push(Value::Object(id));
            }
            Instruction::BeginObjectMethodSignature => {
                let frame = self.frames.last_mut().expect("method member frame");
                let owner = frame
                    .force
                    .as_ref()
                    .ok_or_else(|| invalid("method signature owner"))?
                    .owner;
                frame.environment.this_value = Some(Value::Object(owner));
                if !frame.environment.scopes.set_first_receiver(owner) {
                    return Err(invalid("method signature scope"));
                }
            }
            Instruction::EndObjectMethodSignature => {
                let frame = self.frames.last_mut().expect("method member frame");
                let receiver = frame
                    .force
                    .as_ref()
                    .ok_or_else(|| invalid("method signature receiver"))?
                    .receiver;
                frame.environment.this_value = Some(Value::Object(receiver));
                if !frame.environment.scopes.set_first_receiver(receiver) {
                    return Err(invalid("method signature scope"));
                }
            }
            _ => unreachable!("step_instruction_declarations"),
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_instruction_cold_ops(&mut self, instruction: Instruction) -> Result<(), RuntimeError> {
        match instruction {
            Instruction::ImportModule(_)
            | Instruction::ImportGlob(_)
            | Instruction::GlobMember
            | Instruction::PrepareModuleImports(_)
            | Instruction::LoadPrimary(_)
            | Instruction::EvaluateQuery(_)
            | Instruction::EvaluateRawQuery(_)
            | Instruction::InitializeModuleParent
            | Instruction::CheckModuleOutput
            | Instruction::BootstrapStdlib
            | Instruction::MatchModuleVersion
            | Instruction::EncodeUtf8
            | Instruction::EncodePklBinary
            | Instruction::ResourceProperty(_)
            | Instruction::ResolveEvaluatorSettingsPath
            | Instruction::NetRcHeaders
            | Instruction::MakeReference
            | Instruction::PlatformCurrent
            | Instruction::ReleaseCurrent
            | Instruction::BenchmarkRun
            | Instruction::AnalyzeImportGraph
            | Instruction::ReadResource
            | Instruction::ReadResourceOrNull
            | Instruction::ReadResourceGlob(_) => self.step_cold_ops_io_and_module(instruction),
            Instruction::OutputRenderer
            | Instruction::RenderPcf { .. }
            | Instruction::RenderPklBinary { .. }
            | Instruction::RenderProtobuf { .. }
            | Instruction::ProtobufRenderType
            | Instruction::RenderXml { .. }
            | Instruction::RenderJsonnet { .. }
            | Instruction::RenderJson { .. }
            | Instruction::RenderPlist { .. }
            | Instruction::RenderYaml { .. }
            | Instruction::RenderProperties { .. }
            | Instruction::ReflectCall(_)
            | Instruction::NetCall(_)
            | Instruction::SyntaxCall(_)
            | Instruction::SyntaxProperty(_)
            | Instruction::JsonParse
            | Instruction::YamlParse { .. }
            | Instruction::MirrorProperty(_) => self.step_cold_ops_render_and_stdlib(instruction),
            Instruction::BeginConversion(_)
            | Instruction::ConversionNext { .. }
            | Instruction::ConversionValue
            | Instruction::ConversionPair
            | Instruction::AppendConvertedMember
            | Instruction::EndConversion
            | Instruction::ConvertObject(_)
            | Instruction::ReadConversionProperty
            | Instruction::BeginLazyCollection(_)
            | Instruction::LazyCollectionNext { .. }
            | Instruction::LazyCollectionAccept { .. }
            | Instruction::EndLazyCollection
            | Instruction::BeginCollectionEvery
            | Instruction::CollectionEveryAccept { .. }
            | Instruction::EndCollectionEvery
            | Instruction::BeginCollectionTransform(_)
            | Instruction::BeginCollectionProjection(_)
            | Instruction::CollectionKeyOrder
            | Instruction::CollectionTransformNext { .. }
            | Instruction::CollectionTransformProject { .. }
            | Instruction::CollectionFlatMapNext { .. }
            | Instruction::AppendStrictElement
            | Instruction::EndCollectionTransform
            | Instruction::CollectionDistinctStep { .. }
            | Instruction::CollectionContainsStep { .. }
            | Instruction::IntSeqConstructor
            | Instruction::MakeIntSeq
            | Instruction::CheckIntSeqStep
            | Instruction::BeginIntSeq(_)
            | Instruction::IntSeqNext { .. }
            | Instruction::IntSeqAccept
            | Instruction::EndIntSeq => self.step_cold_ops_collections(instruction),
            Instruction::CheckByte => self.check_byte(),
            Instruction::MakeBytes { length } => self.step_cold_ops_make_bytes(length),
            Instruction::EmptyDynamic => {
                let empty = self.empty_object(crate::heap::CollectionKind::Dynamic);
                self.stack.push(Value::Object(empty));
                Ok(())
            }
            Instruction::CheckLogicalLeft { or } => self.step_cold_ops_check_logical(or, true),
            Instruction::CheckLogicalRight { or } => self.step_cold_ops_check_logical(or, false),
            Instruction::ObjectDefault
            | Instruction::ObjectDefaultProperty
            | Instruction::CheckObjectParameters { .. }
            | Instruction::RegexConstructor
            | Instruction::PairConstructor
            | Instruction::NullConstructor
            | Instruction::CheckNullDefault => self.step_cold_ops_base_builtins(instruction),
            other => self.step_cold_ops_misc(other),
        }
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_cold_ops_check_logical(&mut self, or: bool, left: bool) -> Result<(), RuntimeError> {
        let value = self.pop()?;
        if !matches!(value, Value::Bool(_)) {
            let operator = if or { "||" } else { "&&" };
            let name =
                crate::diagnostic_values::type_name(&value, &self.heap, &self.program.module_name)?;
            let rendered = crate::diagnostic_values::render(
                &value,
                &self.heap,
                &self.program.module_name,
                80,
            )?;
            let error = if left {
                RuntimeError::with_program_values(
                    ErrorKind::Type,
                    format!("Operator `{operator}` is not defined for left operand type `{name}`."),
                    &[("Left operand", rendered)],
                )
            } else {
                RuntimeError::with_program_values(
                    ErrorKind::Type,
                    format!(
                        "Operator `{operator}` is not defined for operand types `Boolean` and `{name}`."
                    ),
                    &[
                        ("Left operand", (!or).to_string().into()),
                        ("Right operand", rendered),
                    ],
                )
            };
            return Err(error);
        }
        self.stack.push(value);
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_cold_ops_base_builtins(
        &mut self,
        instruction: Instruction,
    ) -> Result<(), RuntimeError> {
        match instruction {
            Instruction::ObjectDefault => self.object_default()?,
            Instruction::ObjectDefaultProperty => {
                let receiver = self.conversion_receiver()?;
                if !self.object_default_member(receiver)? {
                    return Err(invalid("object default receiver"));
                }
            }
            Instruction::CheckObjectParameters { target } => {
                self.check_object_parameters(target)?
            }
            Instruction::RegexConstructor => {
                let value = self.regex_constructor()?;
                self.stack.push(value);
            }
            Instruction::PairConstructor => {
                let value = self.pair_constructor();
                self.stack.push(value);
            }
            Instruction::NullConstructor => {
                let value = self.null_constructor();
                self.stack.push(value);
            }
            Instruction::CheckNullDefault => self.check_null_default()?,
            _ => unreachable!("step_cold_ops_base_builtins"),
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_cold_ops_make_bytes(&mut self, length: usize) -> Result<(), RuntimeError> {
        if self.stack.len() < length {
            return Err(invalid("Bytes literal stack"));
        }
        let values = self.stack.split_off(self.stack.len() - length);
        let bytes = values
            .into_iter()
            .map(|value| match value {
                Value::Int(value) => Ok(value.get() as u8),
                _ => Err(invalid("checked Bytes argument")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.stack.push(Value::Bytes(bytes.into()));
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_cold_ops_io_and_module(
        &mut self,
        instruction: Instruction,
    ) -> Result<(), RuntimeError> {
        match instruction {
            Instruction::ImportModule(spec) => self.begin_import(*spec)?,
            Instruction::ImportGlob(spec) => {
                let authored = spec
                    .import
                    .as_ref()
                    .ok_or_else(|| invalid("glob import spec"))?
                    .authored
                    .clone();
                self.begin_glob(*spec, authored)?;
            }
            Instruction::GlobMember => self.load_glob_member()?,
            Instruction::PrepareModuleImports(unit) => self.prepare_module_imports(unit)?,
            Instruction::LoadPrimary(source) => self.begin_primary(source)?,
            Instruction::EvaluateQuery(expression) => self.begin_query(*expression)?,
            Instruction::EvaluateRawQuery(expression) => self.begin_raw_query(*expression)?,
            Instruction::InitializeModuleParent => self.initialize_module_parent()?,
            Instruction::CheckModuleOutput => self.check_module_output()?,
            Instruction::BootstrapStdlib => self.bootstrap_stdlib()?,
            Instruction::MatchModuleVersion => {
                let Value::String(value) = self.pop()? else {
                    return Err(invalid("checked version string"));
                };
                let valid = annotations::matches_module_version(&value);
                self.stack.push(Value::Bool(valid));
            }
            Instruction::EncodeUtf8 => {
                let Value::String(value) = self.pop()? else {
                    return Err(invalid("UTF-8 encoding operand"));
                };
                self.stack
                    .push(Value::Bytes(value.to_java_utf8().into_bytes().into()));
            }
            Instruction::EncodePklBinary => {
                self.begin_pkl_binary_encode_value()?;
            }
            Instruction::ResourceProperty(property) => self.resource_property(property)?,
            Instruction::ResolveEvaluatorSettingsPath => self.resolve_evaluator_settings_path()?,
            Instruction::NetRcHeaders => self.step_net_rc_headers()?,
            Instruction::MakeReference => self.step_make_reference()?,
            Instruction::PlatformCurrent => self.platform_current()?,
            Instruction::ReleaseCurrent => self.release_current()?,
            Instruction::BenchmarkRun => self.benchmark_run()?,
            Instruction::AnalyzeImportGraph => self.begin_analysis()?,
            Instruction::ReadResource
            | Instruction::ReadResourceOrNull
            | Instruction::ReadResourceGlob(_) => {
                self.step_read_resource(instruction)?;
            }
            _ => unreachable!("step_cold_ops_io_and_module"),
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_cold_ops_render_and_stdlib(
        &mut self,
        instruction: Instruction,
    ) -> Result<(), RuntimeError> {
        match instruction {
            Instruction::OutputRenderer => self.output_renderer()?,
            Instruction::RenderPcf { document } => {
                self.begin_render(document, rendering::Format::Pcf)?
            }
            Instruction::RenderPklBinary { document } => {
                self.begin_pkl_binary_render(document)?;
            }
            Instruction::RenderProtobuf { document } => self.begin_protobuf_render(document)?,
            Instruction::ProtobufRenderType => self.protobuf_render_type()?,
            Instruction::RenderXml { document } => {
                self.begin_xml_render(document)?;
            }
            Instruction::RenderJsonnet { document } => {
                self.begin_jsonnet_render(document)?;
            }
            Instruction::RenderJson { document } => {
                self.begin_render(document, rendering::Format::Json)?
            }
            Instruction::RenderPlist { document } => {
                self.begin_render(document, rendering::Format::Plist)?;
            }
            Instruction::RenderYaml { document } => {
                self.begin_render(document, rendering::Format::Yaml)?;
            }
            Instruction::RenderProperties { document } => {
                self.begin_render(document, rendering::Format::Properties)?
            }
            Instruction::ReflectCall(operation) => self.begin_reflection(operation)?,
            Instruction::NetCall(operation) => self.begin_net_call(operation)?,
            Instruction::SyntaxCall(operation) => self.begin_syntax_call(operation)?,
            Instruction::SyntaxProperty(prop) => self.begin_syntax_property(prop)?,
            Instruction::JsonParse => self.begin_json_parse()?,
            Instruction::YamlParse { all } => self.begin_yaml_parse(all)?,
            Instruction::MirrorProperty(name) => self.begin_mirror_property(name)?,
            _ => unreachable!("step_cold_ops_render_and_stdlib"),
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_cold_ops_collections(&mut self, instruction: Instruction) -> Result<(), RuntimeError> {
        match instruction {
            Instruction::BeginConversion(operation) => self.begin_conversion(operation)?,
            Instruction::ConversionNext { end } => self.conversion_next(end)?,
            Instruction::ConversionValue => self.conversion_value()?,
            Instruction::ConversionPair => self.conversion_pair()?,
            Instruction::AppendConvertedMember => self.append_converted_member()?,
            Instruction::EndConversion => self.end_conversion()?,
            Instruction::ConvertObject(operation) => self.convert_object(operation)?,
            Instruction::ReadConversionProperty => self.read_conversion_property()?,
            Instruction::BeginLazyCollection(operation) => self.begin_lazy_collection(operation)?,
            Instruction::LazyCollectionNext { end } => self.lazy_collection_next(end)?,
            Instruction::LazyCollectionAccept { next, end } => {
                self.lazy_collection_accept(next, end)?
            }
            Instruction::EndLazyCollection => self.end_lazy_collection()?,
            Instruction::BeginCollectionEvery => self.begin_collection_every()?,
            Instruction::CollectionEveryAccept { next } => self.collection_every_accept(next)?,
            Instruction::EndCollectionEvery => self.end_collection_every()?,
            Instruction::BeginCollectionTransform(operation) => {
                self.begin_collection_transform(operation)?
            }
            Instruction::BeginCollectionProjection(operation) => {
                self.begin_collection_projection(operation)?
            }
            Instruction::CollectionKeyOrder => self.collection_key_order()?,
            Instruction::CollectionTransformNext { end } => self.collection_transform_next(end)?,
            Instruction::CollectionTransformProject { next } => {
                self.collection_transform_project(next)?
            }
            Instruction::CollectionFlatMapNext { end } => self.collection_flat_map_next(end)?,
            Instruction::AppendStrictElement => self.append_strict_element()?,
            Instruction::EndCollectionTransform => self.end_collection_transform()?,
            Instruction::CollectionDistinctStep { next, end } => {
                self.collection_distinct_step(next, end)?
            }
            Instruction::CollectionContainsStep { matched } => {
                self.collection_contains_step(matched)?
            }
            Instruction::IntSeqConstructor => {
                let value = self.int_seq_constructor();
                self.stack.push(value);
            }
            Instruction::MakeIntSeq => self.make_int_seq()?,
            Instruction::CheckIntSeqStep => self.check_int_seq_step()?,
            Instruction::BeginIntSeq(operation) => self.begin_int_seq(operation)?,
            Instruction::IntSeqNext { end } => self.int_seq_next(end)?,
            Instruction::IntSeqAccept => self.int_seq_accept()?,
            Instruction::EndIntSeq => self.end_int_seq()?,
            _ => unreachable!("step_cold_ops_collections"),
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_cold_ops_misc(&mut self, instruction: Instruction) -> Result<(), RuntimeError> {
        match instruction {
            Instruction::GuestCatch { or_null } => {
                self.begin_guest_catch(or_null)?;
            }
            Instruction::ReferenceRenderMethod => {
                let id = self.pop()?.as_object()?;
                let domain = self
                    .heap
                    .get(id)?
                    .reference()
                    .ok_or_else(|| invalid("reference render receiver"))?
                    .domain
                    .as_object()?;
                self.retire_saturated_method_cache(
                    &Value::Object(domain),
                    &"renderReference".into(),
                )?;
                self.force(
                    domain,
                    domain,
                    PklString::from("renderReference"),
                    false,
                    true,
                    true,
                )?;
            }
            Instruction::Trace { operand_span } => {
                self.begin_trace(operand_span)?;
            }
            Instruction::Throw => {
                let value = self.pop()?;
                let Value::String(message) = value else {
                    return Err(type_error(
                        &TypeCheck::String,
                        &value,
                        &self.program.module_name,
                        &self.heap,
                    )?);
                };
                let mut error = RuntimeError::new(ErrorKind::Type, message.clone());
                error.java_exception_message =
                    Some(("org.pkl.core.runtime.VmEvalException", message));
                return Err(error);
            }
            Instruction::StringRepeat => self.repeat_string()?,
            Instruction::CollectionJoin => self.begin_collection_join()?,
            Instruction::ModuleRelativePathTo => self.module_relative_path_to()?,
            Instruction::StringEncode => self.encode_string()?,
            Instruction::PrepareFunctionAmendment { body, arity } => {
                self.prepare_function_amendment(body, arity)?
            }
            Instruction::BeginFunctionAmendment { end, function } => {
                self.begin_function_amendment(end, function)?
            }
            Instruction::EndFunctionAmendment => {}
            Instruction::InvokeAmendedParent => self.invoke_amended_parent()?,
            Instruction::ContinueFunctionAmendment => self.continue_function_amendment()?,
            Instruction::CheckMixinArgument => self.check_mixin_argument()?,
            Instruction::MakeRegex => self.make_regex()?,
            Instruction::RegexMatchProperty(property) => self.regex_match_property(property)?,
            Instruction::MakePair => {
                let second = self.pop()?;
                let first = self.pop()?;
                let value = self.make_pair(first, second);
                self.stack.push(value);
            }
            Instruction::JavaValueString => {
                let value = self.pop()?;
                self.java_value_string(value)?;
            }
            Instruction::ApplyEntryDefault => {
                let argument = self.pop()?;
                let Value::Function(id) = self.pop()? else {
                    return Err(invalid("entry default is not a function"));
                };
                self.frames
                    .last_mut()
                    .expect("active frame")
                    .callsite_hidden = true;
                self.invoke_function(id, vec![argument], false)?;
            }
            Instruction::PipeApply => {
                let right = self.pop()?;
                let left = self.pop()?;
                let Value::Function(id) = right else {
                    let headline = PklString::join(
                        &[
                            "Operator `|>` is not defined for operand types `".into(),
                            crate::diagnostic_values::type_name(
                                &left,
                                &self.heap,
                                &self.program.module_name,
                            )?,
                            "` and `".into(),
                            crate::diagnostic_values::type_name(
                                &right,
                                &self.heap,
                                &self.program.module_name,
                            )?,
                            "`.".into(),
                        ],
                        "",
                    );
                    let left_val = crate::diagnostic_values::render(
                        &left,
                        &self.heap,
                        &self.program.module_name,
                        80,
                    )?;
                    let right_val = crate::diagnostic_values::render(
                        &right,
                        &self.heap,
                        &self.program.module_name,
                        80,
                    )?;
                    return Err(RuntimeError::with_program_values(
                        ErrorKind::Type,
                        headline,
                        &[("Left operand", left_val), ("Right operand", right_val)],
                    ));
                };
                self.frames
                    .last_mut()
                    .expect("active frame")
                    .callsite_hidden = true;
                self.invoke_function(id, vec![left], false)?;
            }
            _ => unreachable!("step_cold_ops_misc"),
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_to_string(&mut self) -> Result<(), RuntimeError> {
        let value = self.pop()?;
        self.push_string_value(value)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn push_string_value(&mut self, value: Value) -> Result<(), RuntimeError> {
        if let Value::Object(id) = value
            && let Some(entry) = self.heap.get(id)?.foreign_map_entry()
        {
            // Apple Pkl 0.33.0 (#1872): List/Set/Listing.join and interpolation use
            // ToStringNode -> UnaryExpressionNode fallback -> VmUtils.getClass(operand),
            // which raises VmBugException("Unknown Pkl data type `k=v`.") for Map.Entry.
            let format_part = |part: &Value| -> Result<PklString, RuntimeError> {
                if let Value::String(s) = part {
                    Ok(s.clone())
                } else if self.is_list(part) || self.is_set(part) {
                    crate::diagnostic_values::render_multiline(
                        part,
                        &self.heap,
                        &self.program.module_name,
                    )
                } else if self.is_map(part)
                    || matches!(
                        part,
                        Value::Class(_) | Value::TypeAlias(_) | Value::Function(_)
                    )
                {
                    crate::diagnostic_values::render_string(
                        part,
                        &self.heap,
                        &self.program.module_name,
                        usize::MAX,
                    )
                } else {
                    scalar_string(part)
                }
            };
            let formatted = format_part(&entry[0])?
                .concat(&"=".into())
                .concat(&format_part(&entry[1])?);
            let message = PklString::from("Unknown Pkl data type `")
                .concat(&formatted)
                .concat(&"`.".into());
            return Err(RuntimeError::foreign(
                crate::java_exception::provenance::ForeignOperation::UnknownPklDataType {
                    value: formatted,
                },
                message,
            ));
        }
        if let Value::Object(id) = value
            && self.heap.get(id)?.reference().is_some()
        {
            self.render_reference(id)?;
        } else if self.is_set(&value) || self.is_list(&value) {
            let text = crate::diagnostic_values::render_multiline(
                &value,
                &self.heap,
                &self.program.module_name,
            )?;
            self.stack.push(Value::string(text));
        } else if matches!(
            value,
            Value::TypeAlias(_) | Value::Class(_) | Value::Function(_)
        ) || self.is_map(&value)
        {
            let text = crate::diagnostic_values::render_string(
                &value,
                &self.heap,
                &self.program.module_name,
                usize::MAX,
            )?;
            self.stack.push(Value::string(text));
        } else if let Value::Object(id) = value {
            if collections::is_typed_class(&self.heap, id)? || self.heap.get(id)?.is_module {
                // Pkl interpolation virtually invokes Typed.toString; user
                // overrides can avoid forcing the receiver altogether.
                let site = self.current_method_call_site()?;
                let code_owner = self
                    .frames
                    .last()
                    .expect("ToString frame")
                    .environment
                    .code_owner;
                let function = self.heap.allocate(Object {
                    function: Some(Function {
                        block: self.program.typed_string_block,
                        arity: 0,
                        method: true,
                        captured_this: None,
                    }),
                    environment: Environment {
                        locals: vec![Value::Object(id)],
                        code_owner,
                        ..Environment::default()
                    },
                    ..Object::default()
                });
                self.invoke_function(function, Vec::new(), true)?;
                self.frames
                    .last_mut()
                    .expect("implicit ToString call")
                    .method_call_site = Some(Box::new(site));
            } else {
                self.begin_object_string(Value::Object(id))?;
            }
        } else {
            self.stack.push(Value::string(scalar_string(&value)?));
        }
        Ok(())
    }

    fn begin_class_init(
        &mut self,
        class_id: ObjectId,
        header_span: Span,
        source: Option<Arc<crate::value::RuntimeSource>>,
    ) {
        let frame_index = self.frames.len().saturating_sub(1);
        self.class_init_frames.push(frame_index);
        self.pending_classes
            .push_back((class_id, header_span, source, frame_index));
    }

    fn unwind_class_init_state(&mut self, cleanup_start: usize) {
        self.class_init_frames.retain(|&idx| idx < cleanup_start);
        self.pending_classes
            .retain(|(_, _, _, idx)| *idx < cleanup_start);
    }

    fn end_class_init(&mut self) -> Result<(), RuntimeError> {
        self.class_init_frames.pop();
        if !self.class_init_frames.is_empty() {
            return Ok(());
        }
        while let Some((class_id, header_span, source, _)) = self.pending_classes.pop_front() {
            self.check_abstract_methods(class_id, header_span, source)?;
            self.check_method_overrides(class_id)?;
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn check_method_overrides(&self, class_id: ObjectId) -> Result<(), RuntimeError> {
        let prototype = self.heap.get_class(class_id)?.prototype;
        let proto_obj = self.heap.get(prototype)?;
        let Some(parent) = proto_obj.parent else {
            return Ok(());
        };
        for member in proto_obj.members.iter().filter(|m| m.method && !m.local) {
            let inherited = self.inherited_member(parent, member)?;
            let (parent_name, parent_count) = if let Some(inherited) = inherited {
                let parent_block = self.method_function_block(inherited.code);
                let parent_count = self
                    .program
                    .metadata
                    .get(parent_block)
                    .map_or(0, |meta| meta.type_parameter_count);
                (self.qualified_member_name(parent_block), parent_count)
            } else if let Some((builtin_parent, builtin_count)) =
                self.builtin_superclass_method_info(parent, &member.name)?
            {
                (PklString::from(builtin_parent), builtin_count)
            } else {
                continue;
            };
            let child_block = self.method_function_block(member.code);
            let child_count = self
                .program
                .metadata
                .get(child_block)
                .map_or(0, |meta| meta.type_parameter_count);
            if child_count != parent_count {
                let child_name = self.qualified_member_name(child_block);
                let plural = if parent_count == 1 { "" } else { "s" };
                let mut error = RuntimeError::new(
                    ErrorKind::Type,
                    format!(
                        "Expected method `{child_name}` overriding `{parent_name}` to have {parent_count} type parameter{plural}, but got {child_count}."
                    ),
                );
                if let Some(span) = self
                    .program
                    .metadata
                    .get(child_block)
                    .and_then(|meta| meta.declaration)
                {
                    error = error.at(span);
                }
                return Err(error);
            }
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn check_abstract_methods(
        &self,
        class_id: ObjectId,
        header_span: Span,
        source: Option<Arc<crate::value::RuntimeSource>>,
    ) -> Result<(), RuntimeError> {
        let class_def = self.heap.class_definition(class_id)?;
        if class_def.abstract_ {
            return Ok(());
        }
        let mut stack_chain = [class_id; 8];
        let mut stack_len = 0usize;
        let mut heap_chain: Option<Vec<ObjectId>> = None;
        let mut current = Some(class_id);
        let mut seen = SmallObjectIdSet::new();
        let mut has_any_abstract = false;
        while let Some(cid) = current {
            if !seen.insert(cid) {
                break;
            }
            let cls = self.heap.get_class(cid)?;
            let proto_obj = self.heap.get(cls.prototype)?;
            // Canonical `pkl:base` Module/Typed/Object/Any declare zero abstract methods.
            if collections::is_canonical_object_root(proto_obj)
                || matches!(
                    proto_obj
                        .builtin_type()
                        .and_then(classes::BuiltinClass::from_type),
                    Some(classes::BuiltinClass::Ordinary(output::MODULE))
                )
            {
                break;
            }
            if !has_any_abstract
                && proto_obj
                    .members
                    .iter()
                    .any(|m| m.method && !m.local && m.abstract_member())
            {
                has_any_abstract = true;
            }
            if let Some(vec) = &mut heap_chain {
                vec.push(cid);
            } else if stack_len < stack_chain.len() {
                stack_chain[stack_len] = cid;
                stack_len += 1;
            } else {
                let mut vec = Vec::with_capacity(16);
                vec.extend_from_slice(&stack_chain);
                vec.push(cid);
                heap_chain = Some(vec);
            }
            current = cls.superclass;
        }
        if !has_any_abstract {
            return Ok(());
        }
        let chain_slice: &[ObjectId] = match &heap_chain {
            Some(vec) => vec.as_slice(),
            None => &stack_chain[..stack_len],
        };
        let mut method_order: Vec<PklString> = Vec::new();
        let mut methods: crate::heap::FastMap<PklString, (bool, Option<PklString>)> =
            crate::heap::FastMap::default();
        for &cid in chain_slice.iter().rev() {
            let proto = self.heap.get_class(cid)?.prototype;
            let obj = self.heap.get(proto)?;
            for member in &obj.members {
                if !member.method || member.local {
                    continue;
                }
                if !methods.contains_key(&member.name) {
                    method_order.push(member.name.clone());
                }
                let sig = self
                    .program
                    .metadata
                    .get(member.code)
                    .and_then(|meta| meta.method_signature.as_ref().map(|(s, _)| s.clone()));
                methods.insert(member.name.clone(), (member.abstract_member(), sig));
            }
        }
        let mut missing = Vec::new();
        for name in method_order {
            if let Some((true, sig)) = methods.get(&name) {
                missing.push(sig.clone().unwrap_or_else(|| name.concat(&"()".into())));
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let display_name = self.heap.class_display_name(class_id)?;
        let message = if missing.len() == 1 {
            PklString::join(
                &[
                    "Class `".into(),
                    display_name,
                    "` should either be declared `abstract`, or should implement method `".into(),
                    missing[0].clone(),
                    "`.".into(),
                ],
                "",
            )
        } else {
            PklString::join(
                &[
                    "Class `".into(),
                    display_name,
                    "` should either be declared `abstract`, or should implement the following methods:\n"
                        .into(),
                    PklString::join(&missing, "\n"),
                ],
                "",
            )
        };
        // Apple Pkl 0.33.0 (#1849): VmClass.checkAbstractMethods() reports the error on the
        // enclosing module frame (memberName = null -> module name), not `module#ClassName`.
        let class_member = PklString::from("");
        let top_meta = self
            .frames
            .last()
            .and_then(|frame| self.program.metadata.get(frame.block));
        let top_matches_class = top_meta.is_some_and(|meta| {
            meta.member == class_member
                && meta.source.as_ref().map(|s| &s.uri) == source.as_ref().map(|s| &s.uri)
        });
        let mut error = RuntimeError::new(ErrorKind::Type, message);
        if top_matches_class {
            error = error.at(header_span);
        } else {
            error.frames.push(RuntimeFrame {
                anonymous: false,
                source,
                span: header_span,
                member: class_member,
            });
        }
        Err(error)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_begin_class(&mut self, instruction: Instruction) -> Result<(), RuntimeError> {
        let Instruction::BeginClass {
            template,
            class,
            header_span,
            end,
        } = instruction
        else {
            unreachable!("step_begin_class")
        };
        if let Some(id) = self.class_singletons.get(&template).copied() {
            self.stack.push(Value::Class(id));
            self.frames.last_mut().expect("active frame").pc = end;
        } else {
            let environment = self
                .frames
                .last()
                .expect("active frame")
                .environment
                .clone();
            let declaration_code = self.frames.last().map(|frame| frame.block);
            let source = declaration_code
                .and_then(|code| self.program.metadata.get(code))
                .and_then(|metadata| metadata.source.clone());
            // Primary Programs can acquire their source after bytecode
            // compilation. Resolve the missing URI from this class's
            // declaring block, never from the renderer or its caller.
            let origin_uri = class.origin_uri.clone().or_else(|| {
                let metadata = declaration_code.and_then(|code| self.program.metadata.get(code))?;
                metadata
                    .unit
                    .and_then(|unit| self.program.units.get(unit.0 as usize))
                    .and_then(|unit| {
                        unit.identity
                            .as_ref()
                            .map(|identity| identity.original_uri.clone())
                            .or_else(|| unit.source.as_ref().map(|source| source.uri.clone()))
                    })
                    .or_else(|| metadata.source.as_ref().map(|source| source.uri.clone()))
            });
            let mut class = class;
            class.origin_uri = origin_uri;
            class.module = class
                .module
                .or_else(|| Some(self.current_module_name().into()));
            let id = self.heap.allocate(Object {
                class_definition: Some(class),
                cold: Some(Box::new(crate::heap::ObjectCold {
                    class_initializing: true,
                    declaration_code,
                    ..crate::heap::ObjectCold::default()
                })),
                environment,
                ..Object::default()
            });
            let class = self.heap.allocate_class(id);
            Arc::make_mut(&mut self.class_singletons).insert(template, class);
            self.declaration_roots_dirty = true;
            self.begin_class_init(class, header_span, source);
            self.stack.push(Value::Class(class));
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_set_class_parent(&mut self) -> Result<(), RuntimeError> {
        let Value::Class(parent) = self.pop()? else {
            return Err(RuntimeError::new(
                ErrorKind::Type,
                "Superclass must be a class.",
            ));
        };
        let Some(Value::Class(id)) = self.stack.last().cloned() else {
            return Err(invalid("missing class initialization target"));
        };
        let parent_class = self.heap.class_definition(parent)?;
        if id == parent {
            return Err(RuntimeError::new(
                ErrorKind::Type,
                PklString::from("Class `")
                    .concat(
                        parent_class
                            .module
                            .as_ref()
                            .unwrap_or(&self.program.module_name),
                    )
                    .concat(&"#".into())
                    .concat(&parent_class.name)
                    .concat(&"` cannot extend itself.".into()),
            ));
        }
        if !parent_class.open && !parent_class.abstract_ {
            let mut error = RuntimeError::new(
                ErrorKind::Type,
                PklString::from("Cannot extend non-open class `")
                    .concat(&reference::type_name(
                        &TypeCheck::Class {
                            module: parent_class.module.clone(),
                            id: parent_class.id,
                            name: parent_class.name.clone(),
                        },
                        &self.program.module_name,
                    ))
                    .concat(&"`.".into()),
            );
            error.hint = Some("By default, classes are closed for extension.\nTo make a class extensible, add an `open` modifier: `open class MyClass { ... }`".into());
            return Err(error);
        }
        // Upstream ClassNode uses PClassInfo's module-name predicate here.
        if self.class_external(parent)?
            && !self
                .heap
                .class_definition(id)?
                .module
                .as_ref()
                .is_some_and(|name| name.starts_with("pkl."))
        {
            let mut error = RuntimeError::new(
                ErrorKind::Type,
                PklString::from("Cannot extend external class `")
                    .concat(&self.heap.class_display_name(parent)?)
                    .concat(&"`.".into()),
            );
            error.hint =
                Some("External classes can only be extended by standard library classes.".into());
            return Err(error);
        }
        self.heap.link_superclass(id, Some(parent))?;
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_make_instance(&mut self, template: usize, builtin: bool) -> Result<(), RuntimeError> {
        let Value::Class(parent) = self.pop()? else {
            return Err(RuntimeError::new(ErrorKind::Type, "Expected a class."));
        };
        if self.class_external(parent)? {
            let name = self.heap.class_display_name(parent)?;
            let mut error = RuntimeError::new(
                ErrorKind::Type,
                format!("Cannot instantiate, or amend an instance of, external class `{name}`."),
            );
            error.hint = Some("To create an instance of an external class, use its literal syntax or constructor method.\nExamples:\n* `123` uses literal syntax to create an instance of class `Int`.\n* `Pair(1, 2)` uses the `Pair()` constructor method to create an instance of class `Pair`.".into());
            return Err(error);
        }
        let class_id = parent;
        let parent = self.heap.get_class(class_id)?.prototype;
        let class = self
            .heap
            .get(parent)?
            .class_definition
            .as_ref()
            .ok_or_else(|| invalid("invalid class handle"))?;
        self.check_class_instantiable(class)?;
        let members = if builtin {
            self.program.builtin_objects.get(template)
        } else {
            self.program.objects.get(template)
        }
        .ok_or_else(|| invalid("invalid instance template"))?
        .clone();
        self.validate_object_members(parent, &members)?;
        if members.is_empty() {
            self.stack.push(Value::Object(parent));
            return Ok(());
        }
        let environment = self
            .frames
            .last()
            .expect("active frame")
            .environment
            .clone();
        let id = self.heap.allocate(Object {
            parent: Some(parent),
            instance_class: Some(class_id),
            members: members.into(),
            environment,
            ..Object::default()
        });
        self.stack.push(Value::Object(id));
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_make_object(&mut self, template: usize, has_parent: bool) -> Result<(), RuntimeError> {
        let unit_idx = self
            .program
            .units
            .iter_with_ids()
            .find(|(_, unit)| unit.template == template)
            .map(|(id, _)| id);
        let module_mode = unit_idx.map(|i| self.program.units[i].mode);
        let parent = if has_parent {
            Some(self.pop()?.as_object()?)
        } else if module_mode == Some(modules::ModuleMode::Plain) {
            let class =
                self.canonical_builtin_class(classes::BuiltinClass::Ordinary(output::MODULE));
            Some(self.heap.get_class(class)?.prototype)
        } else {
            None
        };
        if let Some(id) = parent
            && self.heap.get(id)?.reference().is_some()
        {
            return Err(collections::external_amendment_error("pkl.ref#Reference"));
        }
        let members = if let Some(idx) = unit_idx {
            let unit = &self.program.units[idx];
            if unit.mode == modules::ModuleMode::Amends {
                Vec::new()
            } else {
                unit.initial_members.clone()
            }
        } else {
            self.program
                .objects
                .get(template)
                .ok_or_else(|| invalid("invalid object template"))?
                .clone()
        };
        if let Some(parent) = parent
            && unit_idx.is_none()
        {
            self.validate_object_members(parent, &members)?;
            if members.is_empty() {
                self.stack.push(Value::Object(parent));
                return Ok(());
            }
        }
        let environment = self
            .frames
            .last()
            .expect("active frame")
            .environment
            .clone();
        let unit_ref = unit_idx.map(|idx| &self.program.units[idx]);
        let definition = Object {
            is_module: unit_ref.is_some_and(|unit| unit.mode != modules::ModuleMode::Amends),
            module_unit: unit_ref.map(|unit| unit.id),
            class_definition: unit_ref
                .filter(|unit| unit.mode != modules::ModuleMode::Amends)
                .map(|unit| {
                    Box::new(Class {
                        module: None,
                        origin_uri: unit
                            .identity
                            .as_ref()
                            .map(|identity| identity.original_uri.clone())
                            .or_else(|| unit.source.as_ref().map(|source| source.uri.clone())),
                        id: unit.class_id,
                        name: if unit.id.0 == 0 && !unit.standard_library {
                            self.program.module_name.clone()
                        } else {
                            unit.name.clone()
                        },
                        open: unit.modifiers & crate::syntax::ModifierKind::Open.flag() != 0,
                        abstract_: unit.modifiers & crate::syntax::ModifierKind::Abstract.flag()
                            != 0,
                    })
                }),
            cold: unit_ref.map(|unit| {
                Box::new(crate::heap::ObjectCold {
                    ref_module: unit.standard_library
                        && unit
                            .identity
                            .as_ref()
                            .is_some_and(|identity| identity.original_uri == "pkl:ref"),
                    class_initializing: unit.mode == modules::ModuleMode::Extends,
                    class_superclass_initialized: unit.mode == modules::ModuleMode::Plain,
                    module_initializing: true,
                    published_module_members: members.iter().map(|m| m.code).collect(),
                    ..crate::heap::ObjectCold::default()
                })
            }),
            parent,
            members: members.into(),
            environment,
            ..Object::default()
        };
        let existing = self
            .frames
            .last()
            .and_then(|frame| frame.module_receiver)
            .filter(|_| unit_idx.is_some());
        let object = if let Some(receiver) = existing {
            let module_unit = definition.module_unit;
            *self.heap.get_mut(receiver)? = definition;
            // Replacing a pre-allocated module placeholder in place changes
            // its runtime kind/class (e.g. Dynamic -> Typed), invalidating
            // any cached strict-collection checks that observed it.
            if !self.verified_strict_collections.is_empty() {
                self.verified_strict_collections.clear();
            }
            if let Some(unit_id) = module_unit {
                self.heap.register_module(unit_id, receiver);
            }
            receiver
        } else {
            self.heap.allocate(definition)
        };
        if self.heap.get(object)?.class_definition.is_some() {
            let class = self.heap.allocate_class(object);
            if let Some(parent) = parent {
                let superclass = self
                    .heap
                    .object_class(parent)?
                    .ok_or_else(|| invalid("module superclass"))?;
                self.heap.link_superclass(class, Some(superclass))?;
            }
            if self.heap.get(object)?.is_module {
                let (header_span, source) = if let Some(idx) = unit_idx {
                    let unit = &self.program.units[idx];
                    (
                        unit.syntax
                            .as_ref()
                            .and_then(|syntax| syntax.declaration.as_ref())
                            .map_or(Span::new(0, 0), |decl| decl.span),
                        unit.source.clone(),
                    )
                } else {
                    (Span::new(0, 0), None)
                };
                self.begin_class_init(class, header_span, source);
            }
        } else if let Some(parent) = parent {
            let class = self.heap.object_class(parent)?;
            self.heap.get_mut(object)?.instance_class = class;
        }
        if let Some(idx) = unit_idx {
            self.frames.last_mut().unwrap().module_receiver = Some(object);
            let cache_update = {
                let unit = &self.program.units[idx];
                unit.identity.as_ref().map(|identity| {
                    if let Some(key) = unit.singleton_cache_key() {
                        (Some(key.into()), None)
                    } else {
                        (
                            None,
                            Some((identity.original_uri.clone(), identity.resolved_uri.clone())),
                        )
                    }
                })
            };
            if let Some(update) = cache_update {
                match update {
                    (Some(key), _) => {
                        Arc::make_mut(&mut self.modules_stdlib)
                            .insert(key, modules::CachedModule::Value(object));
                    }
                    (None, Some((orig, res))) => {
                        self.modules_original
                            .insert(orig, modules::CachedModule::Value(object));
                        self.last_warm_module = None;
                        self.modules_resolved
                            .insert(res, modules::CachedModule::Value(object));
                    }
                    _ => {}
                }
            }
        }
        self.stack.push(Value::Object(object));
        if unit_idx.is_some() {
            self.frames
                .last_mut()
                .expect("module frame")
                .environment
                .scopes
                .push(Scope {
                    receiver: object,
                    owner: object,
                });
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn step_read_resource(&mut self, instruction: Instruction) -> Result<(), RuntimeError> {
        let nullable = matches!(instruction, Instruction::ReadResourceOrNull);
        let glob_spec = match instruction {
            Instruction::ReadResourceGlob(spec) => Some(spec),
            _ => None,
        };
        let glob = glob_spec.is_some();
        if self.callback_closing {
            return Err(RuntimeError::new(ErrorKind::Closed, "evaluator is closing"));
        }
        let uri = match self.pop()? {
            Value::String(uri) => uri,
            operand => {
                let operator = if glob {
                    "read*"
                } else if nullable {
                    "read?"
                } else {
                    "read"
                };
                let headline = PklString::join(
                    &[
                        format!("Operator `{operator}` is not defined for operand type `").into(),
                        crate::diagnostic_values::type_name(
                            &operand,
                            &self.heap,
                            &self.program.module_name,
                        )?,
                        "`.".into(),
                    ],
                    "",
                );
                let rendered = crate::diagnostic_values::render(
                    &operand,
                    &self.heap,
                    &self.program.module_name,
                    80,
                )?;
                return Err(RuntimeError::with_program_values(
                    ErrorKind::Type,
                    headline,
                    &[("Operand", rendered)],
                ));
            }
        };
        if let Some(spec) = glob_spec {
            return self.begin_glob(*spec, uri);
        }
        if self.in_stdlib_bootstrap() {
            // StdLibModule's private context contains no caller properties
            // or environment. Only base's nullable format read is required.
            if nullable && uri == "prop:pkl.outputFormat" {
                self.stack.push(Value::Null);
                return Ok(());
            }
            return Err(RuntimeError::new(
                ErrorKind::Unsupported,
                "Resource reader is unavailable in standard-library initialization.",
            ));
        }
        let id = self.next_request;
        self.next_request = id
            .checked_add(1)
            .ok_or_else(|| invalid("Host request IDs exhausted"))?;
        let module_uri = self
            .frames
            .last()
            .and_then(|frame| self.program.metadata.get(frame.block))
            .and_then(|metadata| {
                metadata
                    .unit
                    .and_then(|unit| self.program.units.get(unit.0 as usize))
                    // Explicit foreign source metadata can replace a
                    // primary compiled block's declaration provenance.
                    // Its old unit ID must not override that source.
                    .filter(|unit| match (&metadata.source, &unit.source) {
                        (None, _) => unit.id == crate::modules::UnitId(0) && !unit.standard_library,
                        (Some(source), Some(unit_source)) => Arc::ptr_eq(source, unit_source),
                        _ => false,
                    })
            })
            .and_then(|unit| unit.identity.as_ref())
            .map(|identity| identity.original_uri.clone())
            .or_else(|| {
                self.frames
                    .last()
                    .and_then(|frame| self.program.metadata.get(frame.block))
                    .and_then(|metadata| metadata.source.as_ref())
                    .or(self.context.primary_source.as_ref())
                    .map(|source| source.uri.clone())
            });
        let request = ReadRequest {
            id,
            uri,
            module_uri,
            resolved_uri: None,
            nullable,
        };
        self.begin_read_resolution(request)?;
        Ok(())
    }

    // A returned Frame and type-check continuations are large cold locals.
    // Keep them off the stack of every non-Return VM instruction.
    #[inline(never)]
    fn finish_return(&mut self) -> Result<(), RuntimeError> {
        let base = self.frames.last().expect("active frame").base;
        if self.stack.len() != base + 1 {
            return Err(invalid("unbalanced return stack"));
        }
        let mut value = self.pop()?;
        if let Some(force) = &mut self.frames.last_mut().expect("active frame").force {
            // A successful cast exits its Java try block before cache publication.
            force.stolen_cast = None;
        }
        let builtin_fast_classes = self.builtin_fast_classes;
        let allow_constraints = self.active_type_trackers == 0;
        while let Some(force) = &mut self.frames.last_mut().expect("active frame").force
            && !force.skip_typecheck
            && !force.inherited_types.is_empty()
        {
            let fast_ok = {
                let (ty, _, _, owner) = &force.inherited_types[0];
                let owner = *owner;
                self.heap.get(owner).ok().is_some_and(|owner_obj| {
                    owner_obj.environment.type_arguments.is_empty()
                        && owner_obj.environment.method_type_arguments.is_empty()
                        && fast_eval_type_in_poll(
                            ty,
                            &value,
                            &owner_obj.environment,
                            &self.heap,
                            &self.resolved_declarations,
                            &self.program,
                            builtin_fast_classes,
                            owner_obj.is_module.then_some(owner),
                            Some(&mut self.verified_strict_collections),
                            allow_constraints,
                            0,
                        ) == Some(true)
                })
            };
            if fast_ok {
                force.inherited_types.remove(0);
                continue;
            }
            let receiver = force.receiver;
            let (mut ty, span, member, owner) = force.inherited_types.remove(0);
            let declaration = self
                .heap
                .get(owner)?
                .members
                .iter()
                .find(|m| m.name == force.name && !m.method && !m.local && m.entry == force.entry)
                .ok_or_else(|| invalid("missing inherited declaration"))?
                .code;
            if let Some(resolved) = self.resolve_property_type(declaration, owner, &ty) {
                ty = resolved;
                if self.heap.get(owner).ok().is_some_and(|owner_obj| {
                    owner_obj.environment.type_arguments.is_empty()
                        && owner_obj.environment.method_type_arguments.is_empty()
                        && fast_eval_type_in_poll(
                            &ty,
                            &value,
                            &owner_obj.environment,
                            &self.heap,
                            &self.resolved_declarations,
                            &self.program,
                            builtin_fast_classes,
                            owner_obj.is_module.then_some(owner),
                            Some(&mut self.verified_strict_collections),
                            allow_constraints,
                            0,
                        ) == Some(true)
                }) {
                    continue;
                }
            }
            if let Some(result) = self.try_fast_lazy_collection_check(
                &ty,
                &value,
                |vm| {
                    let executable =
                        if let Some(parent) = vm.heap.get(owner)?.environment.executable_owner {
                            vm.heap
                                .executable_child(parent, ExecutionSite::Member(declaration))?
                        } else {
                            vm.executable_root(declaration)
                        };
                    Ok(TypeNodeId(vm.heap.executable_child(
                        executable,
                        ExecutionSite::PropertyType(declaration),
                    )?))
                },
                |vm| {
                    vm.program
                        .metadata
                        .get(declaration)
                        .and_then(|m| m.source.clone())
                },
                |_| member.clone(),
                |vm| {
                    let mut environment = vm.heap.get(owner)?.environment.clone();
                    environment.outer_value = environment.this_value.clone();
                    environment.this_value = Some(Value::Object(receiver));
                    environment.scopes.insert(0, Scope { receiver, owner });
                    environment.custom_this = vm
                        .frames
                        .last()
                        .expect("type frame")
                        .environment
                        .custom_this;
                    Ok(environment)
                },
            )? {
                value = result;
                continue;
            }
            let ty = ty.substituted(&self.heap.get(owner)?.environment)?;
            let source = self
                .program
                .metadata
                .get(declaration)
                .and_then(|m| m.source.clone());
            let node = if typecheck::needs_type_identity(&ty) {
                let executable =
                    if let Some(parent) = self.heap.get(owner)?.environment.executable_owner {
                        self.heap
                            .executable_child(parent, ExecutionSite::Member(declaration))?
                    } else {
                        self.executable_root(declaration)
                    };
                // Synthetic stdlib members carry annotation metadata without
                // an authored CheckType instruction. Their declaration still
                // owns a distinct annotation site, shared with direct checks.
                Some(TypeNodeId(self.heap.executable_child(
                    executable,
                    ExecutionSite::PropertyType(declaration),
                )?))
            } else {
                None
            };
            let mut frames = vec![RuntimeFrame {
                anonymous: false,
                source,
                span,
                member,
            }];
            let frame = self.frames.last().expect("active frame");
            if let Some(metadata) = self.program.metadata.get(frame.block)
                && let Some(span) = metadata.value_span
            {
                frames.push(RuntimeFrame {
                    anonymous: false,
                    source: metadata.source.clone(),
                    span,
                    member: metadata.member.clone(),
                });
            }
            self.begin_type_node(ty, value, TypeDestination::Return, frames, node)?;
            let mut environment = self.heap.get(owner)?.environment.clone();
            environment.outer_value = environment.this_value.clone();
            environment.this_value = Some(Value::Object(receiver));
            environment.scopes.insert(0, Scope { receiver, owner });
            environment.custom_this = self
                .frames
                .last()
                .expect("type frame")
                .environment
                .custom_this;
            self.frames
                .last_mut()
                .expect("type frame")
                .type_run
                .as_mut()
                .expect("type run")
                .environment = environment;
            return Ok(());
        }
        while let Some(force) = &mut self.frames.last_mut().expect("active frame").force
            && !force.skip_typecheck
            && !force.collection_casts.is_empty()
        {
            let fast_ok = {
                let cast = &force.collection_casts[0];
                cast.environment.type_arguments.is_empty()
                    && cast.environment.method_type_arguments.is_empty()
                    && fast_eval_type_in_poll(
                        &cast.ty,
                        &value,
                        &cast.environment,
                        &self.heap,
                        &self.resolved_declarations,
                        &self.program,
                        builtin_fast_classes,
                        None,
                        Some(&mut self.verified_strict_collections),
                        allow_constraints,
                        0,
                    ) == Some(true)
            };
            if fast_ok {
                force.collection_casts.remove(0);
                continue;
            }
            let stolen = force.stolen_cache_value;
            let receiver = force.receiver;
            let probe = force.entry_probe.clone();
            let cast = force.collection_casts.remove(0);
            let frames = vec![RuntimeFrame {
                anonymous: false,
                source: cast.source,
                span: cast.span,
                member: cast.member,
            }];
            let target = cast
                .node
                .ok_or_else(|| invalid("missing wrapper cast target identity"))?;
            let frame = self.frames.last().expect("cast frame");
            let handler = if stolen {
                let parent = self
                    .heap
                    .get(receiver)?
                    .parent
                    .ok_or_else(|| invalid("stolen Mapping cast without parent"))?;
                let probe = probe.ok_or_else(|| invalid("stolen Mapping cast without probe"))?;
                mapping_ops::CastFailure::new(parent, probe, self.stack.len(), frame.pc, target)
            } else {
                let member = self.program.metadata.get(frame.block).and_then(|metadata| {
                    metadata
                        .value_span
                        .or(metadata.declaration)
                        .map(|span| RuntimeFrame {
                            anonymous: false,
                            source: metadata.source.clone(),
                            span,
                            member: metadata.member.clone(),
                        })
                });
                let constant = self
                    .program
                    .metadata
                    .get(frame.block)
                    .is_some_and(|metadata| metadata.constant_member);
                mapping_ops::CastFailure::known_member(
                    receiver,
                    self.stack.len(),
                    frame.pc,
                    target,
                    member,
                    constant,
                )
            };
            self.frames
                .last_mut()
                .expect("cast frame")
                .force
                .as_mut()
                .expect("cast force")
                .stolen_cast = Some(Box::new(handler));
            self.begin_type_node(cast.ty, value, TypeDestination::Return, frames, cast.node)?;
            let mut environment = cast.environment;
            environment.custom_this = self
                .frames
                .last()
                .expect("type frame")
                .environment
                .custom_this;
            self.frames
                .last_mut()
                .expect("type frame")
                .type_run
                .as_mut()
                .expect("type run")
                .environment = environment;
            return Ok(());
        }
        if let Some(force) = self.frames.last_mut().expect("active frame").force.as_mut()
            && !force.publishing_cache
            && let Some(key) = force.cache.clone()
        {
            // Publication can itself hash/compare keys and suspend. Keep ownership
            // of the pending slot until it succeeds, so failed publication retries.
            force.publishing_cache = true;
            let receiver = force.receiver;
            let probe = force.entry_probe.clone();
            self.complete_cache_probe(receiver, key, value.clone(), probe)?;
            if self
                .frames
                .last()
                .expect("active frame")
                .equality_run
                .is_some()
            {
                if self.frames.len() > 1 {
                    let caller = self.frames.len() - 2;
                    self.frames[caller].callsite_hidden = true;
                }
                self.stack.push(value);
                self.frames.last_mut().expect("active frame").pc -= 1;
                return Ok(());
            }
        }
        if let Some(force) = self.frames.last_mut().expect("active frame").force.as_mut()
            && force.publishing_cache
        {
            force.cache = None;
            force.publishing_cache = false;
        }
        if self.publish_const_receiver(&value)? {
            return Ok(());
        }
        let frame = self.frames.pop().expect("active frame");
        let return_to_type = frame.return_to_type;
        self.recycle_frame(frame);
        if return_to_type {
            self.frames
                .last_mut()
                .and_then(|frame| frame.type_run.as_mut())
                .ok_or_else(|| invalid("missing constraint continuation"))?
                .returned = Some(value);
            return Ok(());
        }
        if let Some(caller) = self.frames.last_mut() {
            caller.callsite_hidden = false;
        }
        self.stack.push(value);
        if self.frames.is_empty() {
            self.finish_top()?;
        }
        Ok(())
    }

    fn jump(&mut self, target: usize) -> Result<(), RuntimeError> {
        let frame = self
            .frames
            .last_mut()
            .ok_or_else(|| invalid("missing frame"))?;
        if target >= self.program.blocks[frame.block].len() {
            return Err(invalid("invalid jump target"));
        }
        frame.pc = target;
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn fast_declaring_module(
    env: &Environment,
    heap: &Heap,
    fallback_module: Option<ObjectId>,
) -> Option<ObjectId> {
    let Some(mut scope) = env.scopes.last() else {
        return fallback_module;
    };
    for _ in 0..8 {
        let obj = heap.get(scope.owner).ok()?;
        if obj.is_module {
            return Some(scope.owner);
        }
        let Some(next) = obj.environment.scopes.last() else {
            return fallback_module;
        };
        scope = next;
    }
    None
}

#[derive(Clone, Copy, Default)]
struct FastBuiltinClasses {
    list: Option<ObjectId>,
    set: Option<ObjectId>,
    map: Option<ObjectId>,
    collection: Option<ObjectId>,
    module: Option<ObjectId>,
    dynamic: Option<ObjectId>,
    typed: Option<ObjectId>,
    object: Option<ObjectId>,
    any: Option<ObjectId>,
}

impl FastBuiltinClasses {
    #[inline]
    fn get(&self, key: classes::BuiltinClass) -> Option<ObjectId> {
        match key {
            classes::BuiltinClass::List => self.list,
            classes::BuiltinClass::Set => self.set,
            classes::BuiltinClass::Map => self.map,
            classes::BuiltinClass::Collection => self.collection,
            classes::BuiltinClass::Ordinary(output::MODULE) => self.module,
            classes::BuiltinClass::Dynamic => self.dynamic,
            classes::BuiltinClass::Typed => self.typed,
            classes::BuiltinClass::Object => self.object,
            classes::BuiltinClass::Any => self.any,
            _ => None,
        }
    }

    #[inline]
    fn record(&mut self, key: classes::BuiltinClass, id: ObjectId) {
        match key {
            classes::BuiltinClass::List => self.list = Some(id),
            classes::BuiltinClass::Set => self.set = Some(id),
            classes::BuiltinClass::Map => self.map = Some(id),
            classes::BuiltinClass::Collection => self.collection = Some(id),
            classes::BuiltinClass::Ordinary(output::MODULE) => self.module = Some(id),
            classes::BuiltinClass::Dynamic => self.dynamic = Some(id),
            classes::BuiltinClass::Typed => self.typed = Some(id),
            classes::BuiltinClass::Object => self.object = Some(id),
            classes::BuiltinClass::Any => self.any = Some(id),
            _ => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum FastStrictTypeKey {
    Any,
    Int,
    Float,
    Number,
    Boolean,
    String,
    NonNull,
    Null,
    Duration,
    Bytes,
    Class(usize),
    Collection(crate::heap::CollectionKind),
    Nullable(Box<FastStrictTypeKey>),
    List(Box<FastStrictTypeKey>),
    Set(Box<FastStrictTypeKey>),
    Map(Box<FastStrictTypeKey>, Box<FastStrictTypeKey>),
    MapStrAny,
    MapStrStr,
    MapStrInt,
}

type VerifiedStrictMap = crate::heap::FastMap<(ObjectId, FastStrictTypeKey), ()>;
type ResolvedDeclMap = crate::heap::FastMap<(usize, ObjectId), type_resolution::DeclarationValue>;

#[allow(clippy::too_many_arguments)]
fn fast_strict_type_key(
    ty: &TypeCheck,
    env: &Environment,
    heap: &Heap,
    resolved_declarations: &ResolvedDeclMap,
    program: &Program,
    builtin_classes: FastBuiltinClasses,
    fallback_module: Option<ObjectId>,
    depth: u8,
) -> Option<FastStrictTypeKey> {
    if depth >= 6 || !env.type_arguments.is_empty() || !env.method_type_arguments.is_empty() {
        return None;
    }
    match ty.resolved() {
        TypeCheck::Any | TypeCheck::Unknown => Some(FastStrictTypeKey::Any),
        TypeCheck::Int => Some(FastStrictTypeKey::Int),
        TypeCheck::Float => Some(FastStrictTypeKey::Float),
        TypeCheck::Number => Some(FastStrictTypeKey::Number),
        TypeCheck::Boolean => Some(FastStrictTypeKey::Boolean),
        TypeCheck::String => Some(FastStrictTypeKey::String),
        TypeCheck::NonNull => Some(FastStrictTypeKey::NonNull),
        TypeCheck::Null => Some(FastStrictTypeKey::Null),
        TypeCheck::Duration => Some(FastStrictTypeKey::Duration),
        TypeCheck::Bytes => Some(FastStrictTypeKey::Bytes),
        TypeCheck::Class { id, .. } => Some(FastStrictTypeKey::Class(*id)),
        TypeCheck::Collection(kind) => Some(FastStrictTypeKey::Collection(*kind)),
        TypeCheck::Nullable(inner) => {
            Some(FastStrictTypeKey::Nullable(Box::new(fast_strict_type_key(
                inner,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                depth + 1,
            )?)))
        }
        TypeCheck::Alias(inner) | TypeCheck::GenericAlias(inner) => fast_strict_type_key(
            inner,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth + 1,
        ),
        TypeCheck::NamedAlias {
            arguments,
            expanded,
            ..
        } if !expanded.has_declared() && arguments.iter().all(|a| !a.has_declared()) => {
            fast_strict_type_key(
                expanded,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                depth + 1,
            )
        }
        TypeCheck::ParameterizedCollection {
            kind: crate::heap::CollectionKind::List,
            arguments,
        } if arguments.len() == 1 => Some(FastStrictTypeKey::List(Box::new(fast_strict_type_key(
            &arguments[0].0,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth + 1,
        )?))),
        TypeCheck::ParameterizedCollection {
            kind: crate::heap::CollectionKind::Set,
            arguments,
        } if arguments.len() == 1 => Some(FastStrictTypeKey::Set(Box::new(fast_strict_type_key(
            &arguments[0].0,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth + 1,
        )?))),
        TypeCheck::ParameterizedCollection {
            kind: crate::heap::CollectionKind::Map,
            arguments,
        } if arguments.len() == 2 => Some(FastStrictTypeKey::Map(
            Box::new(fast_strict_type_key(
                &arguments[0].0,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                depth + 1,
            )?),
            Box::new(fast_strict_type_key(
                &arguments[1].0,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                depth + 1,
            )?),
        )),
        TypeCheck::Declared { recipe, arguments } => {
            let owner = fast_declaring_module(env, heap, fallback_module)?;
            match resolved_declarations.get(&(*recipe, owner)) {
                Some(type_resolution::DeclarationValue::Value(Value::Class(target_cls))) => {
                    if arguments.is_empty() {
                        let class = heap
                            .get(heap.get_class(*target_cls).ok()?.prototype)
                            .ok()?
                            .class_definition
                            .as_ref()?;
                        if let Some(specialized) =
                            classes::specialized_type(class.module.as_ref(), &class.name)
                        {
                            fast_strict_type_key(
                                &specialized,
                                env,
                                heap,
                                resolved_declarations,
                                program,
                                builtin_classes,
                                fallback_module,
                                depth + 1,
                            )
                        } else {
                            Some(FastStrictTypeKey::Class(class.id))
                        }
                    } else if arguments.len() == 1 && builtin_classes.list == Some(*target_cls) {
                        Some(FastStrictTypeKey::List(Box::new(fast_strict_type_key(
                            &arguments[0],
                            env,
                            heap,
                            resolved_declarations,
                            program,
                            builtin_classes,
                            fallback_module,
                            depth + 1,
                        )?)))
                    } else if arguments.len() == 1 && builtin_classes.set == Some(*target_cls) {
                        Some(FastStrictTypeKey::Set(Box::new(fast_strict_type_key(
                            &arguments[0],
                            env,
                            heap,
                            resolved_declarations,
                            program,
                            builtin_classes,
                            fallback_module,
                            depth + 1,
                        )?)))
                    } else if arguments.len() == 2 && builtin_classes.map == Some(*target_cls) {
                        Some(FastStrictTypeKey::Map(
                            Box::new(fast_strict_type_key(
                                &arguments[0],
                                env,
                                heap,
                                resolved_declarations,
                                program,
                                builtin_classes,
                                fallback_module,
                                depth + 1,
                            )?),
                            Box::new(fast_strict_type_key(
                                &arguments[1],
                                env,
                                heap,
                                resolved_declarations,
                                program,
                                builtin_classes,
                                fallback_module,
                                depth + 1,
                            )?),
                        ))
                    } else {
                        None
                    }
                }
                Some(type_resolution::DeclarationValue::Value(Value::TypeAlias(alias_id)))
                    if arguments.is_empty() =>
                {
                    let alias = heap.get(*alias_id).ok()?;
                    if !alias.type_alias_initialized() {
                        return None;
                    }
                    if let Some(decl) = alias.type_alias_declaration() {
                        let meta = program.alias_definition(decl)?;
                        if !meta.parameters.is_empty() {
                            return None;
                        }
                        fast_strict_type_key(
                            &meta.body,
                            &alias.environment,
                            heap,
                            resolved_declarations,
                            program,
                            builtin_classes,
                            None,
                            depth + 1,
                        )
                    } else if alias.type_alias().and_then(PklString::as_str) == Some("NonNull") {
                        Some(FastStrictTypeKey::NonNull)
                    } else {
                        None
                    }
                }
                Some(type_resolution::DeclarationValue::Builtin(bty)) if arguments.is_empty() => {
                    fast_strict_type_key(
                        bty,
                        env,
                        heap,
                        resolved_declarations,
                        program,
                        builtin_classes,
                        fallback_module,
                        depth + 1,
                    )
                }
                _ => None,
            }
        }
        _ => None,
    }
}

const FAST_POLL_TYPE_STRUCT_BUDGET: usize = 256;
const FAST_POLL_TYPE_EVAL_BUDGET: usize = 8192;

#[allow(clippy::too_many_arguments)]
fn fast_type_is_resolved(
    ty: &TypeCheck,
    env: &Environment,
    heap: &Heap,
    resolved_declarations: &ResolvedDeclMap,
    program: &Program,
    builtin_classes: FastBuiltinClasses,
    fallback_module: Option<ObjectId>,
    depth: u8,
    budget: &mut usize,
) -> bool {
    if !ty.has_declared() {
        return true;
    }
    if depth >= 8 || *budget == 0 {
        return false;
    }
    *budget -= 1;
    match ty.resolved() {
        TypeCheck::Nullable(inner) | TypeCheck::Alias(inner) | TypeCheck::GenericAlias(inner) => {
            fast_type_is_resolved(
                inner,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                depth + 1,
                budget,
            )
        }
        TypeCheck::Union { types, .. } => types.iter().all(|alt| {
            fast_type_is_resolved(
                alt,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                depth + 1,
                budget,
            )
        }),
        TypeCheck::ParameterizedCollection {
            kind: crate::heap::CollectionKind::List | crate::heap::CollectionKind::Set,
            arguments,
        } if arguments.len() == 1 => fast_type_is_resolved(
            &arguments[0].0,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth + 1,
            budget,
        ),
        TypeCheck::ParameterizedCollection {
            kind: crate::heap::CollectionKind::Map,
            arguments,
        } if arguments.len() == 2 => {
            fast_type_is_resolved(
                &arguments[0].0,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                depth + 1,
                budget,
            ) && fast_type_is_resolved(
                &arguments[1].0,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                depth + 1,
                budget,
            )
        }
        TypeCheck::CollectionBase { arguments } if arguments.len() <= 1 => {
            arguments.first().is_none_or(|(ty, _)| {
                fast_type_is_resolved(
                    ty,
                    env,
                    heap,
                    resolved_declarations,
                    program,
                    builtin_classes,
                    fallback_module,
                    depth + 1,
                    budget,
                )
            })
        }
        TypeCheck::Declared { recipe, arguments } => {
            let Some(owner) = fast_declaring_module(env, heap, fallback_module) else {
                return false;
            };
            match resolved_declarations.get(&(*recipe, owner)) {
                Some(type_resolution::DeclarationValue::Value(Value::Class(target_cls))) => {
                    if arguments.is_empty() {
                        true
                    } else if arguments.len() == 1
                        && (builtin_classes.list == Some(*target_cls)
                            || builtin_classes.set == Some(*target_cls)
                            || builtin_classes.collection == Some(*target_cls))
                    {
                        fast_type_is_resolved(
                            &arguments[0],
                            env,
                            heap,
                            resolved_declarations,
                            program,
                            builtin_classes,
                            fallback_module,
                            depth + 1,
                            budget,
                        )
                    } else if arguments.len() == 2 && builtin_classes.map == Some(*target_cls) {
                        fast_type_is_resolved(
                            &arguments[0],
                            env,
                            heap,
                            resolved_declarations,
                            program,
                            builtin_classes,
                            fallback_module,
                            depth + 1,
                            budget,
                        ) && fast_type_is_resolved(
                            &arguments[1],
                            env,
                            heap,
                            resolved_declarations,
                            program,
                            builtin_classes,
                            fallback_module,
                            depth + 1,
                            budget,
                        )
                    } else {
                        false
                    }
                }
                Some(type_resolution::DeclarationValue::Value(Value::TypeAlias(alias_id)))
                    if arguments.is_empty() =>
                {
                    let Ok(alias) = heap.get(*alias_id) else {
                        return false;
                    };
                    if !alias.type_alias_initialized() {
                        return false;
                    }
                    let Some(decl) = alias.type_alias_declaration() else {
                        return true;
                    };
                    let Some(meta) = program.alias_definition(decl) else {
                        return false;
                    };
                    meta.parameters.is_empty()
                        && fast_type_is_resolved(
                            &meta.body,
                            &alias.environment,
                            heap,
                            resolved_declarations,
                            program,
                            builtin_classes,
                            None,
                            depth + 1,
                            budget,
                        )
                }
                Some(type_resolution::DeclarationValue::Builtin(bty)) if arguments.is_empty() => {
                    fast_type_is_resolved(
                        bty,
                        env,
                        heap,
                        resolved_declarations,
                        program,
                        builtin_classes,
                        fallback_module,
                        depth + 1,
                        budget,
                    )
                }
                _ => false,
            }
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn fast_eval_strict_list_in_poll(
    elem_ty: &TypeCheck,
    val: &Value,
    env: &Environment,
    heap: &Heap,
    resolved_declarations: &ResolvedDeclMap,
    program: &Program,
    builtin_classes: FastBuiltinClasses,
    fallback_module: Option<ObjectId>,
    mut verified: Option<&mut VerifiedStrictMap>,
    allow_constraints: bool,
    depth: u8,
    budget: &mut usize,
) -> Option<bool> {
    let Value::Object(id) = val else {
        let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
        return fast_type_is_resolved(
            elem_ty,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth,
            &mut struct_budget,
        )
        .then_some(false);
    };
    let obj = heap.get(*id).ok()?;
    if obj.collection_kind != crate::heap::CollectionKind::List
        || obj.foreign_map_entry().is_some()
        || obj.is_module
        || obj.reference().is_some()
        || obj.ref_module()
    {
        let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
        return fast_type_is_resolved(
            elem_ty,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth,
            &mut struct_budget,
        )
        .then_some(false);
    }
    if obj.parent.is_some() || obj.instance_class.is_some() || obj.class_definition.is_some() {
        return None;
    }
    let elems = obj.list_elements.as_ref()?;
    if elems.len() != obj.length {
        return None;
    }
    if elem_ty.noop() && !elem_ty.has_declared() {
        return Some(true);
    }
    if elems.is_empty() {
        let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
        return fast_type_is_resolved(
            elem_ty,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth,
            &mut struct_budget,
        )
        .then_some(true);
    }
    let cache_key = if elems.len() >= 4 && verified.is_some() {
        fast_strict_type_key(
            elem_ty,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth,
        )
        .map(|elem_k| (*id, FastStrictTypeKey::List(Box::new(elem_k))))
    } else {
        None
    };
    if let (Some(k), Some(cache)) = (&cache_key, verified.as_deref())
        && cache.contains_key(k)
    {
        return Some(true);
    }
    for elem in elems {
        match fast_eval_type_in_poll_budget(
            elem_ty,
            elem,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            verified.as_deref_mut(),
            allow_constraints,
            depth,
            budget,
        ) {
            Some(true) => continue,
            Some(false) => return Some(false),
            None => return None,
        }
    }
    if let (Some(k), Some(cache)) = (cache_key, verified)
        && cache.len() < 16384
    {
        cache.insert(k, ());
    }
    Some(true)
}

#[allow(clippy::too_many_arguments)]
fn fast_eval_strict_set_in_poll(
    elem_ty: &TypeCheck,
    val: &Value,
    env: &Environment,
    heap: &Heap,
    resolved_declarations: &ResolvedDeclMap,
    program: &Program,
    builtin_classes: FastBuiltinClasses,
    fallback_module: Option<ObjectId>,
    mut verified: Option<&mut VerifiedStrictMap>,
    allow_constraints: bool,
    depth: u8,
    budget: &mut usize,
) -> Option<bool> {
    let Value::Object(id) = val else {
        let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
        return fast_type_is_resolved(
            elem_ty,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth,
            &mut struct_budget,
        )
        .then_some(false);
    };
    let obj = heap.get(*id).ok()?;
    if obj.collection_kind != crate::heap::CollectionKind::Set
        || obj.foreign_map_entry().is_some()
        || obj.is_module
        || obj.reference().is_some()
        || obj.ref_module()
    {
        let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
        return fast_type_is_resolved(
            elem_ty,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth,
            &mut struct_budget,
        )
        .then_some(false);
    }
    if obj.parent.is_some() || obj.instance_class.is_some() || obj.class_definition.is_some() {
        return None;
    }
    if elem_ty.noop() && !elem_ty.has_declared() {
        return Some(true);
    }
    let order = obj.map_index().insertion_order();
    if order.len() != obj.length {
        return None;
    }
    if order.is_empty() {
        let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
        return fast_type_is_resolved(
            elem_ty,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth,
            &mut struct_budget,
        )
        .then_some(true);
    }
    let cache_key = if order.len() >= 4 && verified.is_some() {
        fast_strict_type_key(
            elem_ty,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth,
        )
        .map(|elem_k| (*id, FastStrictTypeKey::Set(Box::new(elem_k))))
    } else {
        None
    };
    if let (Some(k), Some(cache)) = (&cache_key, verified.as_deref())
        && cache.contains_key(k)
    {
        return Some(true);
    }
    for &idx in order.iter() {
        let elem = obj.set_entries.get(idx)?;
        match fast_eval_type_in_poll_budget(
            elem_ty,
            elem,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            verified.as_deref_mut(),
            allow_constraints,
            depth,
            budget,
        ) {
            Some(true) => continue,
            Some(false) => return Some(false),
            None => return None,
        }
    }
    if let (Some(k), Some(cache)) = (cache_key, verified)
        && cache.len() < 16384
    {
        cache.insert(k, ());
    }
    Some(true)
}

#[allow(clippy::too_many_arguments)]
fn fast_eval_strict_map_in_poll(
    key_ty: &TypeCheck,
    val_ty: &TypeCheck,
    val: &Value,
    env: &Environment,
    heap: &Heap,
    resolved_declarations: &ResolvedDeclMap,
    program: &Program,
    builtin_classes: FastBuiltinClasses,
    fallback_module: Option<ObjectId>,
    mut verified: Option<&mut VerifiedStrictMap>,
    allow_constraints: bool,
    depth: u8,
    budget: &mut usize,
) -> Option<bool> {
    let resolved_both = |budget: &mut usize| {
        let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
        fast_type_is_resolved(
            key_ty,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth,
            &mut struct_budget,
        ) && fast_type_is_resolved(
            val_ty,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth,
            &mut struct_budget,
        )
    };
    let Value::Object(id) = val else {
        return resolved_both(budget).then_some(false);
    };
    let obj = heap.get(*id).ok()?;
    if obj.collection_kind != crate::heap::CollectionKind::Map
        || obj.foreign_map_entry().is_some()
        || obj.is_module
        || obj.reference().is_some()
        || obj.ref_module()
    {
        return resolved_both(budget).then_some(false);
    }
    if obj.parent.is_some() || obj.instance_class.is_some() || obj.class_definition.is_some() {
        return None;
    }
    let key_noop = key_ty.noop() && !key_ty.has_declared();
    let val_noop = val_ty.noop() && !val_ty.has_declared();
    if key_noop && val_noop {
        return Some(true);
    }
    if (key_ty.has_declared() || val_ty.has_declared()) && !resolved_both(budget) {
        return None;
    }
    if obj.length == 0 {
        return Some(true);
    }
    let cache_key = if verified.is_some() {
        let kk = fast_strict_type_key(
            key_ty,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            depth,
        );
        kk.and_then(|kk| {
            fast_strict_type_key(
                val_ty,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                depth,
            )
            .and_then(|vk| match (kk, vk) {
                (FastStrictTypeKey::String, FastStrictTypeKey::Any) => {
                    Some((*id, FastStrictTypeKey::MapStrAny))
                }
                (FastStrictTypeKey::String, FastStrictTypeKey::String) => {
                    Some((*id, FastStrictTypeKey::MapStrStr))
                }
                (FastStrictTypeKey::String, FastStrictTypeKey::Int) => {
                    Some((*id, FastStrictTypeKey::MapStrInt))
                }
                (kk, vk) if obj.length >= 4 => {
                    Some((*id, FastStrictTypeKey::Map(Box::new(kk), Box::new(vk))))
                }
                _ => None,
            })
        })
    } else {
        None
    };
    if let (Some(k), Some(cache)) = (&cache_key, verified.as_deref())
        && cache.contains_key(k)
    {
        return Some(true);
    }
    let map_index = obj.map_index();
    let check_kv = |key: &Value,
                    entry_val: &Value,
                    verified: &mut Option<&mut VerifiedStrictMap>,
                    budget: &mut usize|
     -> Option<bool> {
        if !key_noop {
            match fast_eval_type_in_poll_budget(
                key_ty,
                key,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                verified.as_deref_mut(),
                allow_constraints,
                depth,
                budget,
            ) {
                Some(true) => {}
                other => return other,
            }
        }
        if !val_noop {
            if matches!(key, Value::Object(_)) {
                return None;
            }
            match fast_eval_type_in_poll_budget(
                val_ty,
                entry_val,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                verified.as_deref_mut(),
                allow_constraints,
                depth,
                budget,
            ) {
                Some(true) => {}
                other => return other,
            }
        }
        Some(true)
    };
    if let Some(order) = obj.map_key_order() {
        for member in order {
            if member.kind == crate::heap::CollectionMemberKind::Property {
                continue;
            }
            let slot = collections::parse_entry_slot(&member.name)?;
            let entry = map_index.entry(slot)?;
            match check_kv(&member.key, &entry.value, &mut verified, budget) {
                Some(true) => continue,
                other => return other,
            }
        }
    } else {
        let order = map_index.insertion_order();
        if order.len() != obj.length {
            return None;
        }
        for &idx in order.iter() {
            let entry = map_index.entry(idx)?;
            match check_kv(&entry.key, &entry.value, &mut verified, budget) {
                Some(true) => continue,
                other => return other,
            }
        }
    }
    if let (Some(k), Some(cache)) = (cache_key, verified)
        && cache.len() < 16384
    {
        cache.insert(k, ());
    }
    Some(true)
}

#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
#[cfg_attr(target_arch = "wasm32", inline(never))]
#[allow(clippy::too_many_arguments)]
fn fast_eval_type_in_poll(
    ty: &TypeCheck,
    val: &Value,
    env: &Environment,
    heap: &Heap,
    resolved_declarations: &ResolvedDeclMap,
    program: &Program,
    builtin_classes: FastBuiltinClasses,
    fallback_module: Option<ObjectId>,
    verified: Option<&mut VerifiedStrictMap>,
    allow_constraints: bool,
    depth: u8,
) -> Option<bool> {
    let mut budget = FAST_POLL_TYPE_EVAL_BUDGET;
    fast_eval_type_in_poll_budget(
        ty,
        val,
        env,
        heap,
        resolved_declarations,
        program,
        builtin_classes,
        fallback_module,
        verified,
        allow_constraints,
        depth,
        &mut budget,
    )
}

#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
#[cfg_attr(target_arch = "wasm32", inline(never))]
#[allow(clippy::too_many_arguments)]
fn fast_eval_type_in_poll_budget(
    ty: &TypeCheck,
    val: &Value,
    env: &Environment,
    heap: &Heap,
    resolved_declarations: &ResolvedDeclMap,
    program: &Program,
    builtin_classes: FastBuiltinClasses,
    fallback_module: Option<ObjectId>,
    verified: Option<&mut VerifiedStrictMap>,
    allow_constraints: bool,
    depth: u8,
    budget: &mut usize,
) -> Option<bool> {
    if *budget == 0 {
        return None;
    }
    *budget -= 1;
    if let Some(matched) = typecheck::try_fast_leaf_type(ty, val) {
        return Some(matched);
    }
    fast_eval_type_in_poll_slow(
        ty,
        val,
        env,
        heap,
        resolved_declarations,
        program,
        builtin_classes,
        fallback_module,
        verified,
        allow_constraints,
        depth,
        budget,
    )
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn fast_eval_primitive_constraint(code: &[Instruction], val: &Value) -> Option<bool> {
    let mut ops: [&Instruction; 10] = [&Instruction::Return; 10];
    let mut count = 0usize;
    for instr in code {
        if matches!(
            instr,
            Instruction::Observe(_)
                | Instruction::ObserveNativeLiteral { .. }
                | Instruction::PrepareMethodCall { .. }
        ) {
            continue;
        }
        if count >= ops.len() {
            return None;
        }
        ops[count] = instr;
        count += 1;
    }
    if count < 2 || !matches!(ops[count - 1], Instruction::Return) {
        return None;
    }
    let core = &ops[..count - 1];
    match core {
        [
            Instruction::LoadCustomThis,
            Instruction::GetImplicitCustomProperty(name) | Instruction::GetMember(name),
        ]
        | [
            Instruction::LoadCustomThis,
            Instruction::GetImplicitCustomProperty(name) | Instruction::GetMember(name),
            Instruction::Not,
        ] => {
            let negated = core.len() == 3;
            let raw = match (val, name.as_utf8_bytes()?) {
                (Value::String(s), b"isEmpty") => Some(s.is_empty()),
                (Value::String(s), b"isNotEmpty") => Some(!s.is_empty()),
                (Value::String(s), b"isBlank") => Some(s.is_blank()),
                (Value::String(s), b"isNotBlank") => Some(!s.is_blank()),
                (Value::Int(n), b"isPositive") => Some(n.get() >= 0),
                (Value::Int(n), b"isNonZero") => Some(n.get() != 0),
                (Value::Int(n), b"isEven") => Some(n.get() & 1 == 0),
                (Value::Int(n), b"isOdd") => Some(n.get() & 1 != 0),
                (Value::Int(_), b"isFinite") => Some(true),
                (Value::Int(_), b"isInfinite" | b"isNaN") => Some(false),
                (Value::Float(f), b"isPositive") => Some(f.get() >= 0.0),
                (Value::Float(f), b"isNonZero") => Some(f.get() != 0.0),
                (Value::Float(f), b"isFinite") => Some(f.is_finite()),
                (Value::Float(f), b"isInfinite") => Some(f.is_infinite()),
                (Value::Float(f), b"isNaN") => Some(f.is_nan()),
                _ => None,
            }?;
            Some(if negated { !raw } else { raw })
        }
        [Instruction::LoadCustomThis, Instruction::Constant(rhs), op] => match (val, rhs) {
            (Value::Int(a), Value::Int(b)) => match op {
                Instruction::Less => Some(a.get() < b.get()),
                Instruction::LessEqual => Some(a.get() <= b.get()),
                Instruction::Greater => Some(a.get() > b.get()),
                Instruction::GreaterEqual => Some(a.get() >= b.get()),
                Instruction::Equal => Some(a.get() == b.get()),
                Instruction::NotEqual => Some(a.get() != b.get()),
                _ => None,
            },
            (Value::Float(a), Value::Float(b)) => match op {
                Instruction::Less => Some(a.get() < b.get()),
                Instruction::LessEqual => Some(a.get() <= b.get()),
                Instruction::Greater => Some(a.get() > b.get()),
                Instruction::GreaterEqual => Some(a.get() >= b.get()),
                _ => None,
            },
            (Value::Float(a), Value::Int(b)) if b.get().unsigned_abs() <= (1u64 << 53) => {
                let bf = b.get() as f64;
                match op {
                    Instruction::Less => Some(a.get() < bf),
                    Instruction::LessEqual => Some(a.get() <= bf),
                    Instruction::Greater => Some(a.get() > bf),
                    Instruction::GreaterEqual => Some(a.get() >= bf),
                    _ => None,
                }
            }
            _ => None,
        },
        [
            Instruction::LoadCustomThis,
            Instruction::GetImplicitCustomMethod(name) | Instruction::GetMethod(name),
            Instruction::Constant(lo),
            Instruction::Constant(hi),
            Instruction::Call {
                arity: 2,
                method: true,
            },
        ] if name.as_utf8_bytes() == Some(b"isBetween")
            && matches!(val, Value::Int(_) | Value::Float(_))
            && matches!(lo, Value::Int(_) | Value::Float(_))
            && matches!(hi, Value::Int(_) | Value::Float(_)) =>
        {
            let ordered = |a: &Value, b: &Value, lower: bool| match (a, b) {
                (Value::Int(a), Value::Int(b)) => {
                    if lower {
                        a >= b
                    } else {
                        a <= b
                    }
                }
                _ => {
                    let number = |v: &Value| match v {
                        Value::Int(n) => n.get() as f64,
                        Value::Float(n) => n.get(),
                        _ => unreachable!(),
                    };
                    let (a, b) = (number(a), number(b));
                    if lower { a >= b } else { a <= b }
                }
            };
            Some(ordered(val, lo, true) && ordered(val, hi, false))
        }
        [
            Instruction::LoadCustomThis,
            Instruction::GetImplicitCustomMethod(name) | Instruction::GetMethod(name),
            Instruction::RegexConstructor,
            Instruction::Constant(Value::String(pat)),
            Instruction::Call { arity: 1, .. },
            Instruction::Call {
                arity: 1,
                method: true,
            },
        ]
        | [
            Instruction::LoadCustomThis,
            Instruction::GetImplicitCustomMethod(name) | Instruction::GetMethod(name),
            Instruction::RegexConstructor,
            Instruction::Constant(Value::String(pat)),
            Instruction::Call { arity: 1, .. },
            Instruction::Call {
                arity: 1,
                method: true,
            },
            Instruction::Not,
        ] if name.as_utf8_bytes() == Some(b"matches") => {
            let Value::String(text) = val else {
                return None;
            };
            let negated = core.len() == 7;
            let regex = crate::pkl_regex::PklRegex::compile(pat.clone()).ok()?;
            let matched = regex
                .string_predicate(text, crate::pkl_regex::StringPredicate::Matches)
                .ok()?;
            Some(if negated { !matched } else { matched })
        }
        _ => None,
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
#[allow(clippy::too_many_arguments)]
fn fast_eval_type_in_poll_slow(
    ty: &TypeCheck,
    val: &Value,
    env: &Environment,
    heap: &Heap,
    resolved_declarations: &ResolvedDeclMap,
    program: &Program,
    builtin_classes: FastBuiltinClasses,
    fallback_module: Option<ObjectId>,
    mut verified: Option<&mut VerifiedStrictMap>,
    allow_constraints: bool,
    depth: u8,
    budget: &mut usize,
) -> Option<bool> {
    if depth >= 8 || *budget == 0 {
        return None;
    }
    match ty.resolved() {
        TypeCheck::Nothing => Some(false),
        TypeCheck::MetaClass(name) => {
            if name == "Class" {
                Some(matches!(val, Value::Class(_)))
            } else if name == "TypeAlias" {
                Some(matches!(val, Value::TypeAlias(_)))
            } else {
                None
            }
        }
        TypeCheck::ClassType(inner) if !inner.has_declared() && !inner.requires_substitution() => {
            Some(classes::accepts_class_type(inner, val, heap))
        }
        TypeCheck::Collection(kind) => Some(TypeCheck::Collection(*kind).accepts(val, heap)),
        TypeCheck::Class { id, .. } => {
            if *id != classes::TYPED
                && let Value::Object(val_id) = val
                && let Ok(obj) = heap.get(*val_id)
                && obj.foreign_map_entry().is_none()
                && obj.pair().is_none()
                && obj.reference().is_none()
                && let Some(cls) = obj.instance_class
            {
                Some(heap.class_has_ancestor_id(cls, *id))
            } else {
                Some(classes::accepts_nominal(*id, val, heap))
            }
        }
        TypeCheck::Nullable(inner) => {
            if val.is_null() {
                if matches!(inner.resolved(), TypeCheck::VarArgs { .. }) {
                    return None;
                }
                let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
                fast_type_is_resolved(
                    inner,
                    env,
                    heap,
                    resolved_declarations,
                    program,
                    builtin_classes,
                    fallback_module,
                    depth + 1,
                    &mut struct_budget,
                )
                .then_some(true)
            } else {
                fast_eval_type_in_poll_budget(
                    inner,
                    val,
                    env,
                    heap,
                    resolved_declarations,
                    program,
                    builtin_classes,
                    fallback_module,
                    verified,
                    allow_constraints,
                    depth + 1,
                    budget,
                )
            }
        }
        TypeCheck::Alias(inner) | TypeCheck::GenericAlias(inner) => fast_eval_type_in_poll_budget(
            inner,
            val,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            verified,
            allow_constraints,
            depth + 1,
            budget,
        ),
        TypeCheck::NamedAlias {
            arguments,
            expanded,
            ..
        } if !expanded.has_declared() && arguments.iter().all(|a| !a.has_declared()) => {
            fast_eval_type_in_poll_budget(
                expanded,
                val,
                env,
                heap,
                resolved_declarations,
                program,
                builtin_classes,
                fallback_module,
                verified,
                allow_constraints,
                depth + 1,
                budget,
            )
        }
        TypeCheck::Constrained {
            base, constraints, ..
        } if allow_constraints && !constraints.is_empty() && constraints.len() <= 4 => {
            let base_ok = match base.resolved() {
                TypeCheck::String => matches!(val, Value::String(_)),
                TypeCheck::Int => matches!(val, Value::Int(_)),
                TypeCheck::Float => matches!(val, Value::Float(_)),
                TypeCheck::Number => matches!(val, Value::Int(_) | Value::Float(_)),
                _ => return None,
            };
            if !base_ok {
                return Some(false);
            }
            for constraint in constraints {
                if !constraint.arguments.is_empty() {
                    return None;
                }
                let meta = program.metadata.get(constraint.block)?;
                if meta.constraint_root.is_some() {
                    return None;
                }
                let code = program.blocks.get(constraint.block)?;
                match fast_eval_primitive_constraint(code, val)? {
                    true => continue,
                    false => return Some(false),
                }
            }
            Some(true)
        }
        TypeCheck::Union {
            string_literals: true,
            types,
            ..
        } if !types.is_empty() => {
            match val {
                Value::String(actual) => Some(types.iter().any(
                    |alt| matches!(alt.resolved(), TypeCheck::StringLiteral(s) if s == actual),
                )),
                _ => Some(false),
            }
        }
        TypeCheck::Union {
            string_literals: false,
            types,
            ..
        } if !types.is_empty() => {
            for (idx, alt) in types.iter().enumerate() {
                match fast_eval_type_in_poll_budget(
                    alt,
                    val,
                    env,
                    heap,
                    resolved_declarations,
                    program,
                    builtin_classes,
                    fallback_module,
                    verified.as_deref_mut(),
                    allow_constraints,
                    depth + 1,
                    budget,
                ) {
                    Some(true) => {
                        let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
                        if types[idx + 1..].iter().all(|rest| {
                            fast_type_is_resolved(
                                rest,
                                env,
                                heap,
                                resolved_declarations,
                                program,
                                builtin_classes,
                                fallback_module,
                                depth + 1,
                                &mut struct_budget,
                            )
                        }) {
                            return Some(true);
                        }
                        return None;
                    }
                    Some(false) => continue,
                    None => return None,
                }
            }
            Some(false)
        }
        TypeCheck::ParameterizedCollection {
            kind: crate::heap::CollectionKind::List,
            arguments,
        } if arguments.len() == 1 => fast_eval_strict_list_in_poll(
            &arguments[0].0,
            val,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            verified,
            allow_constraints,
            depth + 1,
            budget,
        ),
        TypeCheck::ParameterizedCollection {
            kind: crate::heap::CollectionKind::Set,
            arguments,
        } if arguments.len() == 1 => fast_eval_strict_set_in_poll(
            &arguments[0].0,
            val,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            verified,
            allow_constraints,
            depth + 1,
            budget,
        ),
        TypeCheck::ParameterizedCollection {
            kind: crate::heap::CollectionKind::Map,
            arguments,
        } if arguments.len() == 2 => fast_eval_strict_map_in_poll(
            &arguments[0].0,
            &arguments[1].0,
            val,
            env,
            heap,
            resolved_declarations,
            program,
            builtin_classes,
            fallback_module,
            verified,
            allow_constraints,
            depth + 1,
            budget,
        ),
        TypeCheck::CollectionBase { arguments } if arguments.is_empty() => Some(
            TypeCheck::CollectionBase {
                arguments: Vec::new(),
            }
            .accepts(val, heap),
        ),
        TypeCheck::CollectionBase { arguments } if arguments.len() == 1 => {
            let elem_ty = &arguments[0].0;
            let Value::Object(id) = val else {
                let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
                return fast_type_is_resolved(
                    elem_ty,
                    env,
                    heap,
                    resolved_declarations,
                    program,
                    builtin_classes,
                    fallback_module,
                    depth + 1,
                    &mut struct_budget,
                )
                .then_some(false);
            };
            let obj = heap.get(*id).ok()?;
            match obj.collection_kind {
                crate::heap::CollectionKind::List => fast_eval_strict_list_in_poll(
                    elem_ty,
                    val,
                    env,
                    heap,
                    resolved_declarations,
                    program,
                    builtin_classes,
                    fallback_module,
                    verified,
                    allow_constraints,
                    depth + 1,
                    budget,
                ),
                crate::heap::CollectionKind::Set => fast_eval_strict_set_in_poll(
                    elem_ty,
                    val,
                    env,
                    heap,
                    resolved_declarations,
                    program,
                    builtin_classes,
                    fallback_module,
                    verified,
                    allow_constraints,
                    depth + 1,
                    budget,
                ),
                _ => {
                    let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
                    fast_type_is_resolved(
                        elem_ty,
                        env,
                        heap,
                        resolved_declarations,
                        program,
                        builtin_classes,
                        fallback_module,
                        depth + 1,
                        &mut struct_budget,
                    )
                    .then_some(false)
                }
            }
        }
        TypeCheck::Function {
            parameters, result, ..
        } if matches!(result.resolved(), TypeCheck::Any | TypeCheck::Unknown)
            && parameters.as_ref().is_none_or(|ps| {
                ps.iter()
                    .all(|p| matches!(p.resolved(), TypeCheck::Any | TypeCheck::Unknown))
            }) =>
        {
            if let Value::Function(fid) = val {
                if let Ok(obj) = heap.get(*fid)
                    && obj.amendment().is_none()
                    && obj.native_function().is_none()
                    && let Some(f) = obj.function.as_ref()
                {
                    Some(parameters.as_ref().is_none_or(|ps| f.arity == ps.len()))
                } else {
                    None
                }
            } else {
                Some(false)
            }
        }
        TypeCheck::Declared { recipe, arguments } => {
            let owner = fast_declaring_module(env, heap, fallback_module)?;
            match resolved_declarations.get(&(*recipe, owner)) {
                Some(type_resolution::DeclarationValue::Value(Value::Class(target_cls))) => {
                    if arguments.is_empty() {
                        let class = heap
                            .get(heap.get_class(*target_cls).ok()?.prototype)
                            .ok()?
                            .class_definition
                            .as_ref()?;
                        if let Some(specialized) =
                            classes::specialized_type(class.module.as_ref(), &class.name)
                        {
                            fast_eval_type_in_poll_budget(
                                &specialized,
                                val,
                                env,
                                heap,
                                resolved_declarations,
                                program,
                                builtin_classes,
                                fallback_module,
                                verified,
                                allow_constraints,
                                depth + 1,
                                budget,
                            )
                        } else if class.id != classes::TYPED
                            && let Value::Object(val_id) = val
                            && let Ok(obj) = heap.get(*val_id)
                            && obj.foreign_map_entry().is_none()
                            && obj.pair().is_none()
                            && obj.reference().is_none()
                            && let Some(cls) = obj.instance_class
                        {
                            Some(heap.class_has_ancestor_id(cls, class.id))
                        } else {
                            Some(classes::accepts_nominal(class.id, val, heap))
                        }
                    } else if arguments.len() == 1 && builtin_classes.list == Some(*target_cls) {
                        fast_eval_strict_list_in_poll(
                            &arguments[0],
                            val,
                            env,
                            heap,
                            resolved_declarations,
                            program,
                            builtin_classes,
                            fallback_module,
                            verified,
                            allow_constraints,
                            depth + 1,
                            budget,
                        )
                    } else if arguments.len() == 1 && builtin_classes.set == Some(*target_cls) {
                        fast_eval_strict_set_in_poll(
                            &arguments[0],
                            val,
                            env,
                            heap,
                            resolved_declarations,
                            program,
                            builtin_classes,
                            fallback_module,
                            verified,
                            allow_constraints,
                            depth + 1,
                            budget,
                        )
                    } else if arguments.len() == 2 && builtin_classes.map == Some(*target_cls) {
                        fast_eval_strict_map_in_poll(
                            &arguments[0],
                            &arguments[1],
                            val,
                            env,
                            heap,
                            resolved_declarations,
                            program,
                            builtin_classes,
                            fallback_module,
                            verified,
                            allow_constraints,
                            depth + 1,
                            budget,
                        )
                    } else if arguments.len() == 1
                        && builtin_classes.collection == Some(*target_cls)
                    {
                        let Value::Object(id) = val else {
                            let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
                            return fast_type_is_resolved(
                                &arguments[0],
                                env,
                                heap,
                                resolved_declarations,
                                program,
                                builtin_classes,
                                fallback_module,
                                depth + 1,
                                &mut struct_budget,
                            )
                            .then_some(false);
                        };
                        let obj = heap.get(*id).ok()?;
                        match obj.collection_kind {
                            crate::heap::CollectionKind::List => fast_eval_strict_list_in_poll(
                                &arguments[0],
                                val,
                                env,
                                heap,
                                resolved_declarations,
                                program,
                                builtin_classes,
                                fallback_module,
                                verified,
                                allow_constraints,
                                depth + 1,
                                budget,
                            ),
                            crate::heap::CollectionKind::Set => fast_eval_strict_set_in_poll(
                                &arguments[0],
                                val,
                                env,
                                heap,
                                resolved_declarations,
                                program,
                                builtin_classes,
                                fallback_module,
                                verified,
                                allow_constraints,
                                depth + 1,
                                budget,
                            ),
                            _ => {
                                let mut struct_budget = (*budget).min(FAST_POLL_TYPE_STRUCT_BUDGET);
                                fast_type_is_resolved(
                                    &arguments[0],
                                    env,
                                    heap,
                                    resolved_declarations,
                                    program,
                                    builtin_classes,
                                    fallback_module,
                                    depth + 1,
                                    &mut struct_budget,
                                )
                                .then_some(false)
                            }
                        }
                    } else {
                        None
                    }
                }
                Some(type_resolution::DeclarationValue::Value(Value::TypeAlias(alias_id)))
                    if arguments.is_empty() =>
                {
                    let alias = heap.get(*alias_id).ok()?;
                    if !alias.type_alias_initialized() {
                        return None;
                    }
                    if let Some(decl) = alias.type_alias_declaration() {
                        let meta = program.alias_definition(decl)?;
                        if !meta.parameters.is_empty() {
                            return None;
                        }
                        fast_eval_type_in_poll_budget(
                            &meta.body,
                            val,
                            &alias.environment,
                            heap,
                            resolved_declarations,
                            program,
                            builtin_classes,
                            None,
                            verified,
                            allow_constraints,
                            depth + 1,
                            budget,
                        )
                    } else {
                        let name = alias.type_alias().and_then(PklString::as_str)?;
                        match name {
                            "NonNull" => Some(!val.is_null()),
                            "Int8" => Some(
                                matches!(val, Value::Int(i) if (i8::MIN as i64..=i8::MAX as i64).contains(&i.get())),
                            ),
                            "Int16" => Some(
                                matches!(val, Value::Int(i) if (i16::MIN as i64..=i16::MAX as i64).contains(&i.get())),
                            ),
                            "Int32" => Some(
                                matches!(val, Value::Int(i) if (i32::MIN as i64..=i32::MAX as i64).contains(&i.get())),
                            ),
                            "UInt8" => Some(
                                matches!(val, Value::Int(i) if (0..=u8::MAX as i64).contains(&i.get())),
                            ),
                            "UInt16" => Some(
                                matches!(val, Value::Int(i) if (0..=u16::MAX as i64).contains(&i.get())),
                            ),
                            "UInt32" => Some(
                                matches!(val, Value::Int(i) if (0..=u32::MAX as i64).contains(&i.get())),
                            ),
                            "UInt" => Some(matches!(val, Value::Int(i) if i.get() >= 0)),
                            _ => None,
                        }
                    }
                }
                Some(type_resolution::DeclarationValue::Builtin(bty)) if arguments.is_empty() => {
                    fast_eval_type_in_poll_budget(
                        bty,
                        val,
                        env,
                        heap,
                        resolved_declarations,
                        program,
                        builtin_classes,
                        fallback_module,
                        verified,
                        allow_constraints,
                        depth + 1,
                        budget,
                    )
                }
                _ => None,
            }
        }
        _ => None,
    }
}

enum SlowMemberResolution {
    Found { owner: ObjectId, member: Member },
    Pushed,
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_subscript_map(
    heap: &Heap,
    stack: &mut identity::OperandStack,
    recv_id: ObjectId,
) -> bool {
    let len = stack.len();
    let Ok(obj) = heap.get(recv_id) else {
        return false;
    };
    let Ok(hash) = equality::java_hash_on_heap(heap, &stack[len - 1]) else {
        return false;
    };
    let key_ref = &stack[len - 1];
    let map_index = obj.map_index();
    let mut found = None;
    for slot in map_index.candidates(hash) {
        if let Some(entry) = map_index.entry(slot)
            && equality::same_key(heap, key_ref, &entry.key)
        {
            found = Some(entry.value.clone());
            break;
        }
    }
    if let Some(val) = found {
        stack.pop();
        stack.pop();
        stack.push_raw(val);
        true
    } else {
        false
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_map_values(
    heap: &mut Heap,
    stack: &mut identity::OperandStack,
    recv_id: ObjectId,
) -> bool {
    let Ok(obj) = heap.get(recv_id) else {
        return false;
    };
    let map_index = obj.map_index();
    let order = map_index.insertion_order();
    if order.is_empty() {
        return false;
    }
    let mut values = Vec::with_capacity(order.len());
    let mut approx_bytes = order.len().saturating_mul(std::mem::size_of::<Value>());
    for &idx in order.iter() {
        if let Some(entry) = map_index.entry(idx)
            && matches!(
                entry.key,
                Value::String(_) | Value::Int(_) | Value::Float(_) | Value::Bool(_)
            )
        {
            if let Value::String(s) = &entry.value {
                approx_bytes = approx_bytes.saturating_add(s.len_bytes());
            }
            values.push(entry.value.clone());
        } else {
            return false;
        }
    }
    heap.note_external_allocation(approx_bytes);
    let list_id = heap.allocate_strict_list(values);
    let Some(Value::Object(_)) = stack.pop() else {
        unreachable!()
    };
    stack.push_raw(Value::Object(list_id));
    true
}

#[allow(clippy::too_many_arguments, clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_int_seq_bulk(
    frames: &mut [Box<Frame>],
    heap: &mut Heap,
    program: &Program,
    executable_roots: &ExecutableRoots,
    fast_int_cache: &mut FastIntCache,
    fast_int_captured: &mut Vec<i64>,
    fast_int_vals: &mut Vec<i64>,
    fast_int_locals: &mut Vec<i64>,
    fast_int_calls: &mut Vec<(u32, u32)>,
    consumed: &mut usize,
    max_steps: usize,
) -> bool {
    let cb_fn_id = frames
        .last()
        .and_then(|f| f.int_seq_run.as_ref())
        .and_then(|r| r.fast_int_callback());
    if let Some(fn_id) = cb_fn_id {
        let mut compiled_fast = false;
        if let Ok(cb_obj) = heap.get(fn_id)
            && cb_obj.native_function().is_none()
            && cb_obj.amendment().is_none()
            && let Some(func) = cb_obj.function.as_ref()
        {
            let cb_block = func.block;
            let cb_arity = func.arity;
            if let Some(compiled) =
                fast_int_cache.get_or_compile(cb_block, program.builtin_block_range.end, || {
                    let c = program.blocks.get(cb_block)?;
                    if let Some(fb) = fast_int::FastIntBlock::compile(c, cb_arity) {
                        Some(FastCompiledBlock::Int(Box::new(fb)))
                    } else {
                        fast_int::FastStringInterpBlock::compile(c, cb_arity)
                            .map(|fi| FastCompiledBlock::StringInterp(Box::new(fi)))
                    }
                })
            {
                compiled_fast = true;
                match compiled {
                    FastCompiledBlock::Int(fast_block) => {
                        if fast_int::verify_fast_int_invocation(
                            fast_block,
                            cb_block,
                            fn_id,
                            cb_obj,
                            heap,
                            executable_roots,
                            fast_int_captured,
                        ) {
                            let frame = frames.last_mut().unwrap();
                            let builder = frame.builders.last().copied();
                            let run = frame.int_seq_run.as_mut().unwrap();
                            let budget = max_steps.saturating_sub(*consumed);
                            match run.try_fast_int_bulk(
                                heap,
                                builder,
                                fast_block,
                                fast_int_captured,
                                budget,
                                fast_int_vals,
                                fast_int_locals,
                                fast_int_calls,
                            ) {
                                Ok(steps) => {
                                    *consumed = consumed.saturating_add(steps);
                                    return true;
                                }
                                Err(steps) => {
                                    *consumed = consumed.saturating_add(steps);
                                    run.mark_fast_int_done();
                                }
                            }
                        } else if let Some(run) =
                            frames.last_mut().and_then(|f| f.int_seq_run.as_mut())
                        {
                            run.note_fast_int_unverified();
                        }
                    }
                    FastCompiledBlock::StringInterp(fast_interp) => {
                        if fast_int::verify_fast_interp_invocation(
                            fast_interp,
                            cb_block,
                            cb_obj,
                            heap,
                            executable_roots,
                            fast_int_captured,
                        ) {
                            let frame = frames.last_mut().unwrap();
                            let builder = frame.builders.last().copied();
                            let run = frame.int_seq_run.as_mut().unwrap();
                            let budget = max_steps.saturating_sub(*consumed);
                            match run.try_fast_interp_bulk(
                                heap,
                                builder,
                                fast_interp,
                                fast_int_captured,
                                budget,
                                fast_int_vals,
                                fast_int_locals,
                                fast_int_calls,
                            ) {
                                Ok(steps) => {
                                    *consumed = consumed.saturating_add(steps);
                                    return true;
                                }
                                Err(steps) => {
                                    *consumed = consumed.saturating_add(steps);
                                    run.mark_fast_int_done();
                                }
                            }
                        } else if let Some(run) =
                            frames.last_mut().and_then(|f| f.int_seq_run.as_mut())
                        {
                            run.note_fast_int_unverified();
                        }
                    }
                }
            }
        }
        if !compiled_fast && let Some(run) = frames.last_mut().and_then(|f| f.int_seq_run.as_mut())
        {
            run.mark_fast_int_done();
        }
    }
    false
}

type BindOkCacheEntry = (ExecutableOwnerId, usize, usize, identity::SlotKind, bool);

#[allow(clippy::too_many_arguments, clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_bind_local(
    depth: Option<usize>,
    ty: &TypeCheck,
    block: usize,
    pc: usize,
    active_type_trackers: usize,
    frames: &mut [Box<Frame>],
    stack: &mut identity::OperandStack,
    heap: &Heap,
    program: &Program,
    executable_roots: &ExecutableRoots,
    resolved_declarations: &crate::heap::FastMap<
        (usize, ObjectId),
        type_resolution::DeclarationValue,
    >,
    verified_strict_collections: &mut crate::heap::FastMap<(ObjectId, FastStrictTypeKey), ()>,
    builtin_fast_classes: FastBuiltinClasses,
    cur_exec_block: &mut usize,
    cur_exec_root: &mut Option<ExecutableOwnerId>,
    last_bind_ok: &mut [Option<BindOkCacheEntry>; 2],
    last_bind_next: &mut usize,
) -> bool {
    let frame = frames.last().unwrap();
    if !frame.generator_scopes.is_empty() {
        return false;
    }
    let owner = if let Some(o) = frame.environment.executable_owner {
        o
    } else {
        if *cur_exec_block != block {
            *cur_exec_block = block;
            *cur_exec_root = executable_roots.get(&block).copied();
        }
        let Some(o) = *cur_exec_root else {
            return false;
        };
        o
    };
    let site = (block, pc);
    let cached_hit = last_bind_ok
        .iter()
        .flatten()
        .find(|&&(co, cb, cp, _, _)| co == owner && cb == block && cp == pc)
        .copied();
    // Ultra-fast repeat hit for hot loop/lambda Int or Object bindings.
    if let Some((_, _, _, cached_kind, true)) = cached_hit {
        if cached_kind == identity::SlotKind::Long
            && let Some(Value::Int(v)) = stack.last()
        {
            let unboxed = v.unboxed();
            let index = match depth {
                Some(d) => match frame.environment.locals.len().checked_sub(d + 1) {
                    Some(i) => i,
                    None => return false,
                },
                None => frame.environment.locals.len(),
            };
            let Some(Value::Int(_)) = stack.pop() else {
                unreachable!()
            };
            let env = &mut frames.last_mut().unwrap().environment;
            if depth.is_some() {
                if let Value::Int(slot) = &mut env.locals[index] {
                    *slot = unboxed;
                } else {
                    env.locals[index] = Value::Int(unboxed);
                }
            } else {
                env.locals.push(Value::Int(unboxed));
            }
            env.local_owners.insert(index, (owner, site));
            env.copy_locals.insert(index);
            return true;
        }
        if cached_kind == identity::SlotKind::Object {
            let index = match depth {
                Some(d) => match frame.environment.locals.len().checked_sub(d + 1) {
                    Some(i) => i,
                    None => return false,
                },
                None => frame.environment.locals.len(),
            };
            let stored = stack.pop().unwrap().boxed();
            let env = &mut frames.last_mut().unwrap().environment;
            if depth.is_some() {
                env.locals[index] = stored;
            } else {
                env.locals.push(stored);
            }
            env.local_owners.insert(index, (owner, site));
            env.copy_locals.insert(index);
            return true;
        }
    }
    let top_val = stack.last().unwrap();
    if fast_eval_type_in_poll(
        ty,
        top_val,
        &frame.environment,
        heap,
        resolved_declarations,
        program,
        builtin_fast_classes,
        None,
        Some(verified_strict_collections),
        active_type_trackers == 0,
        0,
    ) != Some(true)
    {
        return false;
    }
    let index = match depth {
        Some(d) => match frame.environment.locals.len().checked_sub(d + 1) {
            Some(i) => i,
            None => return false,
        },
        None => frame.environment.locals.len(),
    };
    let policy = identity::SlotPolicy::from_type(ty);
    let kind = match policy {
        identity::SlotPolicy::Fixed(k) => k,
        identity::SlotPolicy::Adaptive => {
            let actual = match top_val {
                Value::Int(_) => identity::SlotKind::Long,
                Value::Float(_) => identity::SlotKind::Double,
                Value::Bool(_) => identity::SlotKind::Boolean,
                _ => identity::SlotKind::Object,
            };
            if let Some((_, _, _, ck, _)) = cached_hit
                && (ck == actual || ck == identity::SlotKind::Object)
            {
                ck
            } else {
                match heap.local_kind(owner, site) {
                    Ok(Some(prev)) if prev == actual => actual,
                    Ok(Some(identity::SlotKind::Object)) => identity::SlotKind::Object,
                    _ => return false,
                }
            }
        }
    };
    let unconditional = match kind {
        identity::SlotKind::Long => fast_int::is_int_accepting_type(ty),
        identity::SlotKind::Object => matches!(ty.resolved(), TypeCheck::Any | TypeCheck::Unknown),
        _ => false,
    };
    let entry = (owner, block, pc, kind, unconditional);
    if cached_hit != Some(entry) {
        if !matches!(heap.local_kind(owner, site), Ok(Some(existing)) if existing == kind) {
            return false;
        }
        last_bind_ok[*last_bind_next] = Some(entry);
        *last_bind_next ^= 1;
    }
    let stored = match (kind, stack.last().unwrap()) {
        (identity::SlotKind::Long, Value::Int(v)) => {
            let unboxed = v.unboxed();
            let Some(Value::Int(_)) = stack.pop() else {
                unreachable!()
            };
            Value::Int(unboxed)
        }
        (identity::SlotKind::Double, Value::Float(v)) => {
            let unboxed = v.unboxed();
            let Some(Value::Float(_)) = stack.pop() else {
                unreachable!()
            };
            Value::Float(unboxed)
        }
        _ => stack.pop().unwrap().boxed(),
    };
    let env = &mut frames.last_mut().unwrap().environment;
    if depth.is_some() {
        env.locals[index] = stored;
    } else {
        env.locals.push(stored);
    }
    env.local_owners.insert(index, (owner, site));
    env.copy_locals.insert(index);
    true
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_call_speculative_int(
    target_block: usize,
    arity: usize,
    id: ObjectId,
    object: &Object,
    fn_idx: usize,
    stack: &mut identity::OperandStack,
    heap: &Heap,
    program: &Program,
    executable_roots: &ExecutableRoots,
    fast_int_cache: &mut FastIntCache,
    fast_int_captured: &mut Vec<i64>,
    fast_int_vals: &mut Vec<i64>,
    fast_int_locals: &mut Vec<i64>,
    fast_int_calls: &mut Vec<(u32, u32)>,
    consumed: &mut usize,
    max_steps: usize,
) -> bool {
    let Some(fast_block) =
        fast_int_cache.get_or_compile_int(target_block, program.builtin_block_range.end, || {
            program
                .blocks
                .get(target_block)
                .and_then(|c| fast_int::FastIntBlock::compile(c, arity))
                .map(Box::new)
        })
    else {
        return false;
    };
    if !fast_int::verify_fast_int_invocation(
        fast_block,
        target_block,
        id,
        object,
        heap,
        executable_roots,
        fast_int_captured,
    ) {
        return false;
    }
    let mut int_args = [0i64; 4];
    for (i, val) in stack[fn_idx + 1..].iter().enumerate() {
        if let Value::Int(n) = val {
            int_args[i] = n.get();
        }
    }
    let budget = max_steps.saturating_sub(*consumed);
    if budget < 2 {
        return false;
    }
    match fast_block.execute(
        fast_int_captured,
        &int_args[..arity],
        budget,
        fast_int_vals,
        fast_int_locals,
        fast_int_calls,
    ) {
        Ok((res, steps)) => {
            stack.truncate(fn_idx);
            let out = if fast_block.returns_int {
                Value::Int(crate::value_identity::Number::from(res).boxed())
            } else {
                Value::Bool(res != 0)
            };
            stack.push_raw(out);
            *consumed = consumed.saturating_add(steps.max(1));
            true
        }
        Err(steps) => {
            // Bill aborted speculative steps, then fall through to the
            // regular bytecode Call so `pc` always makes forward progress
            // before the loop yields at `consumed >= max_steps`.
            *consumed = consumed.saturating_add(steps);
            false
        }
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_subscript(heap: &Heap, stack: &mut identity::OperandStack) -> bool {
    let len = stack.len();
    let Value::Object(recv_id) = stack[len - 2] else {
        return false;
    };
    let Ok(obj) = heap.get(recv_id) else {
        return false;
    };
    if obj.parent.is_none() && obj.reference().is_none() {
        if obj.collection_kind == CollectionKind::List
            && let Value::Int(idx) = &stack[len - 1]
            && let Ok(index) = usize::try_from(idx.get())
            && let Some(elems) = &obj.list_elements
            && let Some(val) = elems.get(index)
        {
            let cloned = val.clone();
            stack.pop();
            stack.pop();
            stack.push_raw(cloned);
            true
        } else if obj.collection_kind == CollectionKind::Map
            && !obj.has_object_collection_key
            && matches!(&stack[len - 1], Value::String(_) | Value::Int(_))
        {
            poll_fast_subscript_map(heap, stack, recv_id)
        } else {
            false
        }
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments, clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_get_property(
    frames: &[Box<Frame>],
    stack: &mut identity::OperandStack,
    heap: &Heap,
    name: &PklString,
    owner_depth: usize,
    local: bool,
    block: usize,
    pc: usize,
    module_member_cache: &mut ModuleMemberCache,
    module_member_next: &mut usize,
) -> bool {
    let frame = frames.last().unwrap();
    let Some(&scope) = frame.environment.scopes.get(owner_depth) else {
        return false;
    };
    if !local {
        for slot in module_member_cache.iter().flatten() {
            if slot.0 == block && slot.1 == pc && slot.2 == scope.receiver && !slot.3 {
                stack.push_raw(slot.4.clone());
                return true;
            }
        }
    }
    let Ok(obj) = heap.get(scope.receiver) else {
        return false;
    };
    if obj.collection_kind == CollectionKind::Dynamic
        && obj.reference().is_none()
        && obj.pair().is_none()
        && obj.function.is_none()
        && obj.native_function().is_none()
        && (obj.class_definition.is_none() || obj.is_module)
        && obj.member_deprecations_is_empty()
    {
        let Some(val) = fast_lookup_cached(obj, local.then_some(scope.owner), name, false) else {
            return false;
        };
        let cloned = val.clone();
        if !local && obj.is_module {
            module_member_cache[*module_member_next] =
                Some((block, pc, scope.receiver, false, cloned.clone()));
            *module_member_next = (*module_member_next + 1) & 3;
        }
        stack.push_raw(cloned);
        true
    } else {
        false
    }
}

#[allow(clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_get_implicit(
    frames: &[Box<Frame>],
    stack: &mut identity::OperandStack,
    heap: &Heap,
    name: &PklString,
    method: bool,
) -> bool {
    let frame = frames.last().unwrap();
    if method && frame.method_call_site.is_some() {
        return false;
    }
    let recv_id = match &frame.environment.this_value {
        Some(Value::Object(id)) => *id,
        Some(_) => return false,
        None => match frame.environment.scopes.first() {
            Some(scope) => scope.receiver,
            None => return false,
        },
    };
    let Ok(obj) = heap.get(recv_id) else {
        return false;
    };
    if obj.collection_kind == CollectionKind::Dynamic
        && obj.reference().is_none()
        && obj.pair().is_none()
        && obj.function.is_none()
        && obj.native_function().is_none()
        && (obj.class_definition.is_none() || obj.is_module)
        && obj.member_deprecations_is_empty()
    {
        let Some(val) = fast_lookup_cached(obj, None, name, method) else {
            return false;
        };
        stack.push_raw(val.clone());
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments, clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_get_method_property(
    frames: &[Box<Frame>],
    stack: &mut identity::OperandStack,
    heap: &Heap,
    executable_roots: &ExecutableRoots,
    name: &PklString,
    owner_depth: usize,
    local: bool,
    block: usize,
    pc: usize,
    cur_exec_block: &mut usize,
    cur_exec_root: &mut Option<ExecutableOwnerId>,
    method_cache: &mut [(usize, usize, ObjectId, ObjectId); 2],
    method_cache_next: &mut usize,
) -> bool {
    let frame = frames.last().unwrap();
    if frame.method_call_site.is_some() {
        return false;
    }
    let Some(&scope) = frame.environment.scopes.get(owner_depth) else {
        return false;
    };
    if !local {
        if method_cache[0].0 == block
            && method_cache[0].1 == pc
            && method_cache[0].2 == scope.receiver
        {
            stack.push_raw(Value::Function(method_cache[0].3));
            return true;
        }
        if method_cache[1].0 == block
            && method_cache[1].1 == pc
            && method_cache[1].2 == scope.receiver
        {
            stack.push_raw(Value::Function(method_cache[1].3));
            return true;
        }
    }
    let exec_owner = if let Some(o) = frame.environment.executable_owner {
        Some(o)
    } else {
        if *cur_exec_block != block {
            *cur_exec_block = block;
            *cur_exec_root = executable_roots.get(&block).copied();
        }
        *cur_exec_root
    };
    if let Some(owner) = exec_owner {
        match heap.existing_method_call_cache(owner, (block, pc)) {
            Ok(Some(cache)) if cache.is_saturated() => {
                return false;
            }
            Err(_) => return false,
            _ => {}
        }
    }
    let Ok(obj) = heap.get(scope.receiver) else {
        return false;
    };
    let Some(val) = fast_lookup_cached(obj, local.then_some(scope.owner), name, true) else {
        return false;
    };
    if !local && let Value::Function(fn_id) = val {
        method_cache[*method_cache_next] = (block, pc, scope.receiver, *fn_id);
        *method_cache_next ^= 1;
    }
    stack.push_raw(val.clone());
    true
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_equal(stack: &mut identity::OperandStack, negate: bool) -> bool {
    let len = stack.len();
    let eq = match (&stack[len - 2], &stack[len - 1]) {
        (Value::Int(l), Value::Int(r)) => Some(l.get() == r.get()),
        (Value::String(l), Value::String(r)) => Some(l == r),
        (Value::Bool(l), Value::Bool(r)) => Some(l == r),
        (l, r) if l.is_null() && r.is_null() => Some(true),
        (l, r) if l.is_null() || r.is_null() => Some(false),
        (
            Value::String(_),
            Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::Object(_)
            | Value::Function(_)
            | Value::Class(_)
            | Value::TypeAlias(_),
        )
        | (
            Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::Object(_)
            | Value::Function(_)
            | Value::Class(_)
            | Value::TypeAlias(_),
            Value::String(_),
        )
        | (
            Value::Bool(_),
            Value::Int(_)
            | Value::Float(_)
            | Value::Object(_)
            | Value::Function(_)
            | Value::Class(_)
            | Value::TypeAlias(_),
        )
        | (
            Value::Int(_)
            | Value::Float(_)
            | Value::Object(_)
            | Value::Function(_)
            | Value::Class(_)
            | Value::TypeAlias(_),
            Value::Bool(_),
        )
        | (
            Value::Int(_),
            Value::Object(_) | Value::Function(_) | Value::Class(_) | Value::TypeAlias(_),
        )
        | (
            Value::Object(_) | Value::Function(_) | Value::Class(_) | Value::TypeAlias(_),
            Value::Int(_),
        ) => Some(false),
        _ => None,
    };
    if let Some(eq) = eq {
        let res = if negate { !eq } else { eq };
        stack.pop();
        stack.pop();
        stack.push_raw(Value::Bool(res));
        true
    } else {
        false
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_get_member(
    heap: &mut Heap,
    stack: &mut identity::OperandStack,
    name: &PklString,
) -> bool {
    if let Some(Value::String(text)) = stack.last() {
        let out = match name.as_utf8_bytes() {
            Some(b"isEmpty") => Some(Value::Bool(text.is_empty())),
            Some(b"isNotEmpty") => Some(Value::Bool(!text.is_empty())),
            Some(b"isBlank") => Some(Value::Bool(text.is_blank())),
            Some(b"isNotBlank") => Some(Value::Bool(!text.is_blank())),
            Some(b"length") => text
                .as_utf8_bytes()
                .filter(|b| b.is_ascii())
                .map(|b| Value::Int(crate::value_identity::Number::from(b.len() as i64).boxed())),
            Some(b"lastIndex") => text.as_utf8_bytes().filter(|b| b.is_ascii()).map(|b| {
                Value::Int(crate::value_identity::Number::from(b.len() as i64 - 1).boxed())
            }),
            _ => None,
        };
        if let Some(val) = out {
            stack.pop();
            stack.push_raw(val);
            return true;
        }
        return false;
    }
    let Some(&Value::Object(recv_id)) = stack.last() else {
        return false;
    };
    let Ok(obj) = heap.get(recv_id) else {
        return false;
    };
    if matches!(
        obj.collection_kind,
        CollectionKind::List | CollectionKind::Map | CollectionKind::Set
    ) && obj.parent.is_none()
        && matches!(
            name.as_utf8_bytes(),
            Some(b"length" | b"isEmpty" | b"isNotEmpty")
        )
    {
        let val = match name.as_utf8_bytes() {
            Some(b"length") => {
                Value::Int(crate::value_identity::Number::from(obj.length as i64).boxed())
            }
            Some(b"isEmpty") => Value::Bool(obj.length == 0),
            Some(b"isNotEmpty") => Value::Bool(obj.length != 0),
            _ => unreachable!(),
        };
        let Some(Value::Object(_)) = stack.pop() else {
            unreachable!()
        };
        stack.push_raw(val);
        true
    } else if name == "values"
        && obj.collection_kind == CollectionKind::Map
        && obj.parent.is_none()
        && obj.map_key_order().is_none()
        && obj.length > 0
    {
        poll_fast_map_values(heap, stack, recv_id)
    } else if obj.collection_kind == CollectionKind::Dynamic
        && obj.reference().is_none()
        && obj.pair().is_none()
        && obj.function.is_none()
        && obj.native_function().is_none()
        && (obj.class_definition.is_none() || obj.is_module)
        && obj.member_deprecations_is_empty()
    {
        let Some(val) = fast_lookup_cached(obj, None, name, false) else {
            return false;
        };
        let cloned = val.clone();
        let Some(Value::Object(_)) = stack.pop() else {
            unreachable!()
        };
        stack.push_raw(cloned);
        true
    } else {
        false
    }
}

#[allow(clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_make_function(
    frames: &[Box<Frame>],
    stack: &mut identity::OperandStack,
    heap: &mut Heap,
    program: &Program,
    fn_block: usize,
    arity: usize,
) -> bool {
    let Some(fn_code) = program.blocks.get(fn_block) else {
        return false;
    };
    let frame = frames.last().unwrap();
    if frame.environment.executable_owner.is_some() {
        return false;
    }
    let environment = if is_non_capturing_lambda(fn_code, arity) {
        Environment {
            code_owner: frame.environment.code_owner,
            ..Environment::default()
        }
    } else {
        frame.environment.clone()
    };
    let id = heap.allocate_function(
        Function {
            block: fn_block,
            arity,
            method: false,
            captured_this: None,
        },
        None,
        environment,
    );
    stack.push_raw(Value::Function(id));
    true
}

#[allow(clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_resolved_class(
    frames: &[Box<Frame>],
    stack: &mut identity::OperandStack,
    heap: &Heap,
    resolved_declarations: &ResolvedDeclMap,
    ty: &TypeCheck,
) -> bool {
    let frame = frames.last().unwrap();
    if frame.environment.type_arguments.is_empty()
        && frame.environment.method_type_arguments.is_empty()
        && let TypeCheck::Declared { recipe, arguments } = ty.resolved()
        && arguments.is_empty()
        && let Some(owner) = fast_declaring_module(&frame.environment, heap, None)
        && let Some(type_resolution::DeclarationValue::Value(Value::Class(cls))) =
            resolved_declarations.get(&(*recipe, owner))
        && let Ok(cls_rec) = heap.get_class(*cls)
        && let Ok(proto) = heap.get(cls_rec.prototype)
        && let Some(def) = proto.class_definition.as_ref()
        && classes::specialized_type(def.module.as_ref(), &def.name).is_none()
    {
        stack.push_raw(Value::Class(*cls));
        true
    } else {
        false
    }
}

#[allow(clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_reflect_call(
    frames: &[Box<Frame>],
    stack: &mut identity::OperandStack,
    heap: &Heap,
    operation: reflection::Operation,
) -> bool {
    let locals = &frames.last().unwrap().environment.locals;
    let arity = operation.arity();
    let Some(arg) = locals.len().checked_sub(arity).and_then(|s| locals.get(s)) else {
        return false;
    };
    let cached = match operation {
        reflection::Operation::Module => arg
            .heap_id()
            .and_then(|id| heap.get(id).ok())
            .filter(|obj| obj.module_unit.is_some())
            .and_then(|obj| obj.module_mirror()),
        reflection::Operation::Class => match arg {
            Value::Class(id) => heap
                .get_class(*id)
                .ok()
                .and_then(|cls| heap.get(cls.prototype).ok())
                .and_then(|proto| proto.declaration_mirror()),
            _ => None,
        },
        reflection::Operation::TypeAlias => match arg {
            Value::TypeAlias(id) => heap.get(*id).ok().and_then(|obj| obj.declaration_mirror()),
            _ => None,
        },
        _ => None,
    };
    if let Some(mirror_id) = cached {
        stack.push_raw(Value::Object(mirror_id));
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments, clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_call_push_frame(
    frames: &mut Vec<Box<Frame>>,
    frame_pool: &mut Vec<Box<Frame>>,
    stack: &mut identity::OperandStack,
    program: &Program,
    id: ObjectId,
    object: &Object,
    function: &Function,
    target_block: usize,
    arity: usize,
    fn_idx: usize,
    pc: usize,
) -> usize {
    frames.last_mut().unwrap().pc = pc + 1;
    let mut next_frame = frame_pool
        .pop()
        .unwrap_or_else(|| Frame::new_empty(0, 0, 0, Environment::default()));
    let env = &mut next_frame.environment;
    env.locals.clear();
    let captured_len = object.environment.locals.len();
    if captured_len > 0 {
        env.locals.extend_from_slice(&object.environment.locals);
    }
    match arity {
        0 => {
            let Some(Value::Function(_)) = stack.pop() else {
                unreachable!()
            };
        }
        1 => {
            let a0 = stack.pop().unwrap();
            let Some(Value::Function(_)) = stack.pop() else {
                unreachable!()
            };
            env.locals.push(a0);
        }
        2 => {
            let a1 = stack.pop().unwrap();
            let a0 = stack.pop().unwrap();
            let Some(Value::Function(_)) = stack.pop() else {
                unreachable!()
            };
            env.locals.push(a0);
            env.locals.push(a1);
        }
        _ => {
            env.locals.extend(stack.drain(fn_idx + 1..));
            let Some(Value::Function(_)) = stack.pop() else {
                unreachable!()
            };
        }
    }
    if !object.environment.local_owners.is_empty() {
        env.local_owners = object.environment.local_owners.clone();
    }
    env.copy_locals.clear();
    env.restore_for_bindings = false;
    env.outer_value = object.environment.this_value.clone();
    env.this_value = function
        .captured_this
        .clone()
        .or_else(|| object.environment.this_value.clone());
    env.custom_this = None;
    env.executable_owner = object.environment.executable_owner;
    env.code_owner = object.environment.code_owner;
    if !object.environment.type_arguments.is_empty() {
        env.type_arguments = object.environment.type_arguments.clone();
    }
    if !object.environment.type_argument_sources.is_empty() {
        env.type_argument_sources = object.environment.type_argument_sources.clone();
    }
    if !object.environment.method_type_arguments.is_empty() {
        env.method_type_arguments = object.environment.method_type_arguments.clone();
        let type_param_count = program
            .metadata
            .get(target_block)
            .map_or(0, |meta| meta.type_parameter_count);
        for idx in 0..type_param_count {
            env.method_type_arguments.remove(&(target_block, idx));
        }
    }
    env.scopes = object.environment.scopes.clone();
    let next_base = stack.len();
    next_frame.block = target_block;
    next_frame.pc = 0;
    next_frame.base = next_base;
    next_frame.lambda = !function.method;
    next_frame.function_owner = Some(id);
    next_frame.fast_call_frame = true;
    next_frame.captured_locals_len = captured_len;
    frames.push(next_frame);
    next_base
}

#[allow(clippy::too_many_arguments, clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_return_force_publish(
    frames: &mut Vec<Box<Frame>>,
    frame_pool: &mut Vec<Box<Frame>>,
    stack: &identity::OperandStack,
    heap: &mut Heap,
    pc: &mut usize,
    base: &mut usize,
    consumed: &mut usize,
) -> Option<usize> {
    let top_frame = frames.last().unwrap();
    let can_fast_force = frames.len() > 1
        && !top_frame.has_pending_run()
        && top_frame.is_fast_returnable_common()
        && top_frame.force.as_ref().is_some_and(|f| {
            f.inherited_types.is_empty()
                && f.collection_casts.is_empty()
                && !f.publishing_cache
                && f.const_receiver.is_none()
                && f.stolen_cast.is_none()
        });
    if !can_fast_force {
        return None;
    }
    let force = top_frame.force.as_ref().unwrap();
    if let Some(key) = &force.cache {
        if force.entry_probe.is_some()
            || (key.entry && key.owner.is_none())
            || (key.owner.is_some() && !heap.key_equalities.is_empty())
        {
            return None;
        }
        let Ok(obj) = heap.get_mut(force.receiver) else {
            return None;
        };
        if obj.cache_index.len() != obj.cache_slots.len()
            || !obj.cache_index.can_fast_append_no_rehash()
            || (!obj.cache_slots.is_empty() && obj.cache_get_completed(key).is_some())
        {
            return None;
        }
        let val = stack.last().unwrap().clone();
        let _ = obj.cache_index.grow_before_append();
        let index = obj.cache_index.push();
        if obj.cache_index.has_hash() {
            let hash =
                equality::string_hash(&key.name) ^ key.owner.map_or(0, |owner| owner.index as i32);
            let _ = obj.cache_index.put_hash(index, hash, false);
        }
        obj.push_completed_slot(key.clone(), None, val);
    }
    let mut finished = frames.pop().unwrap();
    if frame_pool.len() < 64 {
        finished.force = None;
        finished.prepared_hashes = None;
        finished.fast_reset_for_pool();
        frame_pool.push(finished);
    }
    let caller = frames.last_mut().unwrap();
    caller.callsite_hidden = false;
    let caller_block = caller.block;
    *pc = caller.pc;
    *base = caller.base;
    *consumed += 1;
    if !caller.fast_call_frame && (caller.has_pending_run() || caller.prepared_hashes.is_some()) {
        return None;
    }
    Some(caller_block)
}

#[allow(clippy::too_many_arguments, clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_return_inplace(
    frames: &mut Vec<Box<Frame>>,
    frame_pool: &mut Vec<Box<Frame>>,
    stack: &mut identity::OperandStack,
    heap: &mut Heap,
    program: &Program,
    inplace_loop_cache: &mut (usize, usize, usize, usize, bool),
    block: usize,
    pc: &mut usize,
    base: &mut usize,
    consumed: &mut usize,
) -> Option<Option<usize>> {
    let n_frames = frames.len();
    let caller_block = frames[n_frames - 2].block;
    let caller_pc = frames[n_frames - 2].pc;
    let cached_hit = inplace_loop_cache.0 == block
        && inplace_loop_cache.1 == caller_block
        && inplace_loop_cache.2 == caller_pc;
    let loop_info = if cached_hit {
        Some((inplace_loop_cache.3, inplace_loop_cache.4))
    } else if !frames[n_frames - 2].has_pending_run()
        && frames[n_frames - 2].prepared_hashes.is_none()
    {
        if frames[n_frames - 2].int_seq_run.is_some()
            && let Some(caller_code) = program.blocks.get(caller_block)
            && matches!(caller_code.get(caller_pc), Some(Instruction::IntSeqAccept))
            && let Some(Instruction::Jump(next_pc)) = caller_code.get(caller_pc + 1)
            && let Some(Instruction::IntSeqNext { end }) = caller_code.get(*next_pc)
            && matches!(
                caller_code.get(next_pc + 1),
                Some(Instruction::Call { method: false, .. })
            )
        {
            *inplace_loop_cache = (block, caller_block, caller_pc, *end, false);
            Some((*end, false))
        } else if frames[n_frames - 2].collection_transform.is_some()
            && let Some(caller_code) = program.blocks.get(caller_block)
            && let Some(Instruction::CollectionTransformProject { next }) =
                caller_code.get(caller_pc)
            && matches!(
                caller_code.get(caller_pc + 1),
                Some(Instruction::AppendStrictElement)
            )
            && matches!(caller_code.get(caller_pc + 2), Some(Instruction::Jump(j)) if j == next)
            && let Some(Instruction::CollectionTransformNext { end }) = caller_code.get(*next)
            && matches!(
                caller_code.get(*next + 1),
                Some(Instruction::Call {
                    arity: 1,
                    method: false
                })
            )
        {
            *inplace_loop_cache = (block, caller_block, caller_pc, *end, true);
            Some((*end, true))
        } else {
            None
        }
    } else {
        None
    };
    let (end_target, is_transform_map) = loop_info?;
    let result = stack.pop().unwrap();
    let builder = frames[n_frames - 2].builders.last().copied();
    if !is_transform_map {
        let inplace = frames[n_frames - 2]
            .int_seq_run
            .as_mut()
            .unwrap()
            .try_inplace_accept_and_next(heap, builder, result);
        match inplace {
            Ok(Some((a0, opt_a1))) => {
                let f = frames.last_mut().unwrap();
                let cap = f.captured_locals_len;
                if opt_a1.is_none() && f.environment.locals.len() == cap + 1 {
                    if let (Value::Int(dst), Value::Int(src)) =
                        (&mut f.environment.locals[cap], &a0)
                    {
                        *dst = *src;
                    } else {
                        f.environment.locals[cap] = a0;
                    }
                } else {
                    f.environment.locals.truncate(cap);
                    f.environment.locals.push(a0);
                    if let Some(a1) = opt_a1 {
                        f.environment.locals.push(a1);
                    }
                }
                f.environment.local_owners.truncate_from(cap);
                f.environment.copy_locals.clear();
                *pc = 0;
                *consumed += 4;
                Some(None)
            }
            Ok(None) => {
                let mut finished = frames.pop().unwrap();
                if frame_pool.len() < 64 {
                    finished.fast_reset_for_pool();
                    frame_pool.push(finished);
                }
                let caller = frames.last_mut().unwrap();
                caller.callsite_hidden = false;
                caller.pc = end_target;
                *pc = end_target;
                *base = caller.base;
                *consumed += 4;
                Some(Some(caller_block))
            }
            Err(result) => {
                stack.push_raw(result);
                None
            }
        }
    } else {
        let inplace = frames[n_frames - 2]
            .collection_transform
            .as_mut()
            .unwrap()
            .try_inplace_map_accept_and_next(heap, builder, result);
        match inplace {
            Ok(Some(a0)) => {
                let f = frames.last_mut().unwrap();
                let cap = f.captured_locals_len;
                if f.environment.locals.len() == cap + 1 {
                    f.environment.locals[cap] = a0;
                } else {
                    f.environment.locals.truncate(cap);
                    f.environment.locals.push(a0);
                }
                f.environment.local_owners.truncate_from(cap);
                f.environment.copy_locals.clear();
                *pc = 0;
                *consumed += 5;
                Some(None)
            }
            Ok(None) => {
                let mut finished = frames.pop().unwrap();
                if frame_pool.len() < 64 {
                    finished.fast_reset_for_pool();
                    frame_pool.push(finished);
                }
                let caller = frames.last_mut().unwrap();
                caller.callsite_hidden = false;
                caller.pc = end_target;
                *pc = end_target;
                *base = caller.base;
                *consumed += 5;
                Some(Some(caller_block))
            }
            Err(result) => {
                stack.push_raw(result);
                None
            }
        }
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn fast_map_put_inline(
    heap: &mut Heap,
    verified_strict_collections: &mut VerifiedStrictMap,
    source: ObjectId,
    key: &Value,
    value: &Value,
) -> Option<ObjectId> {
    if !matches!(key, Value::String(_) | Value::Int(_) | Value::Bool(_)) {
        return None;
    }
    let old = heap.get(source).ok()?;
    if old.collection_kind != CollectionKind::Map
        || old.parent.is_some()
        || old.has_object_collection_key
        || old.map_key_order().is_some()
    {
        return None;
    }
    let key_hash = equality::java_hash_on_heap(heap, key).ok()?;
    let old_len = old.length;
    let replacing = {
        let map_index = old.map_index();
        map_index.assoc_candidates(key_hash).find(|slot| {
            map_index
                .entry(*slot)
                .is_some_and(|e| equality::same_key(heap, key, &e.key))
        })
    };
    let mut map_index = old.map_index.clone().unwrap_or_default();
    let key_is_str = matches!(key, Value::String(_));
    let val_is_str = matches!(value, Value::String(_));
    let val_is_int = matches!(value, Value::Int(_));
    let new_len = if let Some(slot) = replacing {
        map_index.set_entry_value(slot, value.clone());
        old_len
    } else {
        map_index
            .insert_map_entry(key_hash, true, key.clone(), value.clone(), |existing_key| {
                equality::java_hash_on_heap(heap, existing_key)
            })
            .ok()?;
        map_index.insertion_order().len()
    };
    let target = heap.allocate(Object {
        collection_kind: CollectionKind::Map,
        length: new_len,
        has_object_collection_key: false,
        map_index: Some(map_index),
        ..Default::default()
    });
    if key_is_str && verified_strict_collections.len() < 16384 {
        if old_len == 0
            || verified_strict_collections.contains_key(&(source, FastStrictTypeKey::MapStrAny))
        {
            verified_strict_collections.insert((target, FastStrictTypeKey::MapStrAny), ());
        }
        if val_is_str
            && (old_len == 0
                || verified_strict_collections
                    .contains_key(&(source, FastStrictTypeKey::MapStrStr)))
        {
            verified_strict_collections.insert((target, FastStrictTypeKey::MapStrStr), ());
        } else if val_is_int
            && (old_len == 0
                || verified_strict_collections
                    .contains_key(&(source, FastStrictTypeKey::MapStrInt)))
        {
            verified_strict_collections.insert((target, FastStrictTypeKey::MapStrInt), ());
        }
    }
    Some(target)
}

#[allow(clippy::too_many_arguments, clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_get_method(
    name: &PklString,
    code: &[Instruction],
    pc: usize,
    block: usize,
    consumed: usize,
    max_steps: usize,
    active_type_trackers: usize,
    profiling_enabled: bool,
    frames: &[Box<Frame>],
    stack: &mut identity::OperandStack,
    heap: &mut Heap,
    program: &Program,
    executable_roots: &ExecutableRoots,
    verified_strict_collections: &mut VerifiedStrictMap,
    cur_exec_block: &mut usize,
    cur_exec_root: &mut Option<ExecutableOwnerId>,
    prep_method_cache: &mut [Option<(ExecutableOwnerId, usize, usize, ObjectId)>; 4],
    prep_method_next: &mut usize,
    module_member_cache: &mut ModuleMemberCache,
    module_member_next: &mut usize,
    fast_int_cache: &mut FastIntCache,
    fast_int_captured: &mut Vec<i64>,
    fast_int_vals: &mut Vec<i64>,
    fast_int_locals: &mut Vec<i64>,
    fast_int_calls: &mut Vec<(u32, u32)>,
) -> Option<(usize, usize)> {
    if name == "toString"
        && active_type_trackers == 0
        && let Some(Value::Int(n)) = stack.last()
    {
        let skip = match (code.get(pc + 1), code.get(pc + 2), code.get(pc + 3)) {
            (
                Some(Instruction::PrepareMethodCall {
                    lookup,
                    arity: 0,
                    after_arguments: false,
                }),
                Some(Instruction::PrepareMethodCall {
                    lookup: l2,
                    arity: 0,
                    after_arguments: true,
                }),
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
            ) if *lookup == pc && *l2 == pc => 4,
            (
                Some(Instruction::PrepareMethodCall {
                    lookup, arity: 0, ..
                }),
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
                _,
            ) if *lookup == pc => 3,
            (
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
                _,
                _,
            ) => 2,
            _ => 0,
        };
        if skip > 0 && consumed + skip <= max_steps {
            let frame = frames.last().unwrap();
            let exec_owner = if let Some(o) = frame.environment.executable_owner {
                Some(o)
            } else {
                if *cur_exec_block != block {
                    *cur_exec_block = block;
                    *cur_exec_root = executable_roots.get(&block).copied();
                }
                *cur_exec_root
            };
            if !exec_owner.is_some_and(|owner| {
                heap.existing_method_call_cache(owner, (block, pc))
                    .ok()
                    .flatten()
                    .is_some_and(|c| {
                        c.is_megamorphic() || c.contains_builtin_class(classes::BuiltinClass::Int)
                    })
            }) {
                return None;
            }
            let s = if let (
                Some(Instruction::Constant(Value::String(suffix))),
                Some(Instruction::Add),
            ) = (code.get(pc + skip), code.get(pc + skip + 1))
                && consumed + skip + 2 <= max_steps
                && let Some(sfx) = suffix.as_str()
                && sfx.is_ascii()
                && sfx.len() <= 16
            {
                let mut ibuf = [0u8; 24];
                let num_str = format_i64_buf(n.get(), &mut ibuf);
                let mut out = [0u8; 40];
                let nlen = num_str.len();
                let slen = sfx.len();
                out[..nlen].copy_from_slice(num_str.as_bytes());
                out[nlen..nlen + slen].copy_from_slice(sfx.as_bytes());
                let combined = PklString::from(
                    std::str::from_utf8(&out[..nlen + slen]).expect("ASCII integer + suffix"),
                );
                let Some(Value::Int(_)) = stack.pop() else {
                    unreachable!()
                };
                stack.push_raw(Value::String(combined));
                return Some((skip + 2, 0));
            } else {
                format_i64_pkl_string(n.get())
            };
            let Some(Value::Int(_)) = stack.pop() else {
                unreachable!()
            };
            stack.push_raw(Value::String(s));
            return Some((skip, 0));
        }
        return None;
    }
    if active_type_trackers == 0
        && let Some(Value::String(text)) = stack.last()
    {
        if name == "toString"
            || (name == "trim"
                && text.as_utf8_bytes().is_some_and(|b| {
                    !b.is_empty()
                        && (0x21..=0x7e).contains(&b[0])
                        && (0x21..=0x7e).contains(&b[b.len() - 1])
                }))
        {
            let skip = match (code.get(pc + 1), code.get(pc + 2), code.get(pc + 3)) {
                (
                    Some(Instruction::PrepareMethodCall {
                        lookup,
                        arity: 0,
                        after_arguments: false,
                    }),
                    Some(Instruction::PrepareMethodCall {
                        lookup: l2,
                        arity: 0,
                        after_arguments: true,
                    }),
                    Some(Instruction::Call {
                        arity: 0,
                        method: true,
                    }),
                ) if *lookup == pc && *l2 == pc => 4,
                (
                    Some(Instruction::PrepareMethodCall {
                        lookup, arity: 0, ..
                    }),
                    Some(Instruction::Call {
                        arity: 0,
                        method: true,
                    }),
                    _,
                ) if *lookup == pc => 3,
                (
                    Some(Instruction::Call {
                        arity: 0,
                        method: true,
                    }),
                    _,
                    _,
                ) => 2,
                _ => 0,
            };
            if skip > 0 && consumed + skip <= max_steps {
                let frame = frames.last().unwrap();
                let exec_owner = if let Some(o) = frame.environment.executable_owner {
                    Some(o)
                } else {
                    if *cur_exec_block != block {
                        *cur_exec_block = block;
                        *cur_exec_root = executable_roots.get(&block).copied();
                    }
                    *cur_exec_root
                };
                if exec_owner.is_some_and(|owner| {
                    heap.existing_method_call_cache(owner, (block, pc))
                        .ok()
                        .flatten()
                        .is_some_and(|c| {
                            c.is_megamorphic()
                                || c.contains_builtin_class(classes::BuiltinClass::String)
                        })
                }) {
                    return Some((skip, 0));
                }
            }
        } else if matches!(
            name.as_utf8_bytes(),
            Some(b"startsWith" | b"endsWith" | b"contains")
        ) && consumed + 5 <= max_steps
            && let (
                Some(Instruction::PrepareMethodCall {
                    lookup: l1,
                    arity: 0,
                    after_arguments: false,
                }),
                Some(arg_instr),
                Some(Instruction::PrepareMethodCall {
                    lookup: l2,
                    arity: 1,
                    after_arguments: true,
                }),
                Some(Instruction::Call {
                    arity: 1,
                    method: true,
                }),
            ) = (
                code.get(pc + 1),
                code.get(pc + 2),
                code.get(pc + 3),
                code.get(pc + 4),
            )
            && *l1 == pc
            && *l2 == pc
        {
            let frame = frames.last().unwrap();
            let arg_str = match arg_instr {
                Instruction::Constant(Value::String(s)) => Some(s),
                Instruction::LoadLocal(depth) => depth
                    .checked_add(1)
                    .and_then(|off| frame.environment.locals.len().checked_sub(off))
                    .and_then(|idx| match &frame.environment.locals[idx] {
                        Value::String(s) => Some(s),
                        _ => None,
                    }),
                _ => None,
            };
            if let Some(pat) = arg_str
                && let (Some(tb), Some(pb)) = (text.as_utf8_bytes(), pat.as_utf8_bytes())
            {
                let exec_owner = if let Some(o) = frame.environment.executable_owner {
                    Some(o)
                } else {
                    if *cur_exec_block != block {
                        *cur_exec_block = block;
                        *cur_exec_root = executable_roots.get(&block).copied();
                    }
                    *cur_exec_root
                };
                if exec_owner.is_some_and(|owner| {
                    heap.existing_method_call_cache(owner, (block, pc))
                        .ok()
                        .flatten()
                        .is_some_and(|c| {
                            c.is_megamorphic()
                                || c.contains_builtin_class(classes::BuiltinClass::String)
                        })
                }) {
                    let res = match name.as_utf8_bytes() {
                        Some(b"startsWith") => Some(tb.starts_with(pb)),
                        Some(b"endsWith") => Some(tb.ends_with(pb)),
                        _ => text.as_str().zip(pat.as_str()).map(|(t, p)| t.contains(p)),
                    };
                    if let Some(res) = res {
                        stack.pop();
                        stack.push_raw(Value::Bool(res));
                        return Some((5, 0));
                    }
                }
            }
        }
        return None;
    }
    let &Value::Object(recv_id) = stack.last()? else {
        return None;
    };
    let mut cached_module_val: Option<Value> = None;
    for slot in module_member_cache.iter().flatten() {
        if slot.0 == block && slot.1 == pc && slot.2 == recv_id && slot.3 {
            cached_module_val = Some(slot.4.clone());
            break;
        }
    }
    let obj = heap.get(recv_id).ok()?;
    let resolved_dyn_method = if let Some(v) = cached_module_val {
        Some((v, true))
    } else if obj.collection_kind == CollectionKind::Dynamic
        && obj.reference().is_none()
        && obj.pair().is_none()
        && obj.function.is_none()
        && obj.native_function().is_none()
        && (obj.class_definition.is_none() || obj.is_module)
        && obj.member_deprecations_is_empty()
    {
        let val = fast_lookup_cached(obj, None, name, true)?;
        let cloned = val.clone();
        let is_mod = obj.is_module;
        if is_mod {
            module_member_cache[*module_member_next] =
                Some((block, pc, recv_id, true, cloned.clone()));
            *module_member_next = (*module_member_next + 1) & 3;
        }
        Some((cloned, is_mod))
    } else {
        None
    };
    if let Some((val, is_mod)) = resolved_dyn_method {
        // Fused 1-arg `Int` direct call for immutable module methods backed by a verified `FastIntBlock`
        // (eliminates `PrepareMethodCall` x2 + `Call` + frame push/bind/return on cross-module calls).
        if is_mod
            && active_type_trackers == 0
            && !profiling_enabled
            && consumed + 6 <= max_steps
            && let Value::Function(fn_id) = val
            && let Some(recv_cls) = obj.instance_class
            && let (
                Some(Instruction::PrepareMethodCall {
                    lookup: l1,
                    arity: 0,
                    after_arguments: false,
                }),
                Some(arg_instr),
                Some(Instruction::PrepareMethodCall {
                    lookup: l2,
                    arity: 1,
                    after_arguments: true,
                }),
                Some(Instruction::Call {
                    arity: 1,
                    method: true,
                }),
            ) = (
                code.get(pc + 1),
                code.get(pc + 2),
                code.get(pc + 3),
                code.get(pc + 4),
            )
            && *l1 == pc
            && *l2 == pc
        {
            let frame = frames.last().unwrap();
            let arg_int = match arg_instr {
                Instruction::Constant(Value::Int(n)) => Some(n.get()),
                Instruction::LoadLocal(depth) => depth
                    .checked_add(1)
                    .and_then(|off| frame.environment.locals.len().checked_sub(off))
                    .and_then(|idx| match &frame.environment.locals[idx] {
                        Value::Int(n) => Some(n.get()),
                        _ => None,
                    }),
                _ => None,
            };
            if let Some(arg0) = arg_int
                && let Ok(fn_obj) = heap.get(fn_id)
                && fn_obj.native_function().is_none()
                && fn_obj.amendment().is_none()
                && let Some(func) = fn_obj.function.as_ref()
                && func.arity == 1
                && fn_obj
                    .method_declaration
                    .is_none_or(|(decl_owner, decl_code)| {
                        heap.get(decl_owner)
                            .is_ok_and(|o| !o.member_deprecations_contains(&decl_code))
                    })
            {
                let exec_owner = if let Some(o) = frame.environment.executable_owner {
                    Some(o)
                } else {
                    if *cur_exec_block != block {
                        *cur_exec_block = block;
                        *cur_exec_root = executable_roots.get(&block).copied();
                    }
                    *cur_exec_root
                };
                let prep_ok = exec_owner.is_some_and(|owner| {
                    let key = Some((owner, block, pc, recv_cls));
                    if prep_method_cache[0] == key
                        || prep_method_cache[1] == key
                        || prep_method_cache[2] == key
                        || prep_method_cache[3] == key
                    {
                        true
                    } else if heap
                        .existing_method_call_cache(owner, (block, pc))
                        .ok()
                        .flatten()
                        .is_some_and(|c| c.is_megamorphic() || c.contains_declared_class(recv_cls))
                    {
                        prep_method_cache[*prep_method_next] = key;
                        *prep_method_next = (*prep_method_next + 1) & 3;
                        true
                    } else {
                        false
                    }
                });
                let target_block = func.block;
                if prep_ok
                    && let Some(fast_block) = fast_int_cache.get_or_compile_int(
                        target_block,
                        program.builtin_block_range.end,
                        || {
                            program
                                .blocks
                                .get(target_block)
                                .and_then(|c| fast_int::FastIntBlock::compile(c, 1))
                                .map(Box::new)
                        },
                    )
                    && fast_block.returns_int
                    && fast_int::verify_fast_int_invocation(
                        fast_block,
                        target_block,
                        fn_id,
                        fn_obj,
                        heap,
                        executable_roots,
                        fast_int_captured,
                    )
                {
                    let budget = max_steps.saturating_sub(consumed + 5);
                    if budget >= 2
                        && let Ok((out, steps)) = fast_block.execute(
                            fast_int_captured,
                            &[arg0],
                            budget,
                            fast_int_vals,
                            fast_int_locals,
                            fast_int_calls,
                        )
                    {
                        let Some(Value::Object(_)) = stack.pop() else {
                            unreachable!()
                        };
                        stack
                            .push_raw(Value::Int(crate::value_identity::Number::from(out).boxed()));
                        return Some((5, steps));
                    }
                }
            }
        }
        let Some(Value::Object(_)) = stack.pop() else {
            unreachable!()
        };
        stack.push_raw(val);
        return Some((1, 0));
    }
    if obj.collection_kind == CollectionKind::List
        && obj.parent.is_none()
        && obj.instance_class.is_none()
        && obj.pair().is_none()
        && obj.reference().is_none()
        && obj.foreign_map_entry().is_none()
        && matches!(
            name.as_utf8_bytes(),
            Some(b"map" | b"fold" | b"toList" | b"contains")
        )
    {
        let frame = frames.last().unwrap();
        let exec_owner = if let Some(o) = frame.environment.executable_owner {
            Some(o)
        } else {
            if *cur_exec_block != block {
                *cur_exec_block = block;
                *cur_exec_root = executable_roots.get(&block).copied();
            }
            *cur_exec_root
        };
        let cached_list = exec_owner.is_some_and(|owner| {
            heap.existing_method_call_cache(owner, (block, pc))
                .ok()
                .flatten()
                .is_some_and(|c| {
                    c.is_megamorphic() || c.contains_builtin_class(classes::BuiltinClass::List)
                })
        });
        if !cached_list {
            return None;
        }
        if name == "toList" && active_type_trackers == 0 {
            let skip = match (code.get(pc + 1), code.get(pc + 2), code.get(pc + 3)) {
                (
                    Some(Instruction::PrepareMethodCall {
                        lookup,
                        arity: 0,
                        after_arguments: false,
                    }),
                    Some(Instruction::PrepareMethodCall {
                        lookup: l2,
                        arity: 0,
                        after_arguments: true,
                    }),
                    Some(Instruction::Call {
                        arity: 0,
                        method: true,
                    }),
                ) if *lookup == pc && *l2 == pc => 4,
                (
                    Some(Instruction::PrepareMethodCall {
                        lookup, arity: 0, ..
                    }),
                    Some(Instruction::Call {
                        arity: 0,
                        method: true,
                    }),
                    _,
                ) if *lookup == pc => 3,
                (
                    Some(Instruction::Call {
                        arity: 0,
                        method: true,
                    }),
                    _,
                    _,
                ) => 2,
                _ => 0,
            };
            if skip > 0 && consumed + skip <= max_steps {
                return Some((skip, 0));
            }
            return None;
        }
        if name == "contains"
            && active_type_trackers == 0
            && consumed + 5 <= max_steps
            && let Some(elems) = obj.list_elements.as_deref()
            && elems.len() <= 512
            && let (
                Some(Instruction::PrepareMethodCall {
                    lookup: l1,
                    arity: 0,
                    after_arguments: false,
                }),
                Some(arg_instr),
                Some(Instruction::PrepareMethodCall {
                    lookup: l2,
                    arity: 1,
                    after_arguments: true,
                }),
                Some(Instruction::Call {
                    arity: 1,
                    method: true,
                }),
            ) = (
                code.get(pc + 1),
                code.get(pc + 2),
                code.get(pc + 3),
                code.get(pc + 4),
            )
            && *l1 == pc
            && *l2 == pc
        {
            let arg_ref = match arg_instr {
                Instruction::Constant(v) => Some(v),
                Instruction::LoadLocal(depth) => depth
                    .checked_add(1)
                    .and_then(|off| frame.environment.locals.len().checked_sub(off))
                    .map(|idx| &frame.environment.locals[idx]),
                _ => None,
            };
            if let Some(needle) = arg_ref
                && matches!(needle, Value::String(_) | Value::Int(_) | Value::Bool(_))
                && elems.iter().all(|e| !matches!(e, Value::Object(_)))
            {
                let found = elems.iter().any(|e| equality::same_key(heap, e, needle));
                stack.pop();
                stack.push_raw(Value::Bool(found));
                return Some((5, 0));
            }
            return None;
        }
        if name == "map" || name == "fold" {
            let (fn_block, arity) = if name == "map" {
                (program.collection_transform_blocks[0], 1)
            } else {
                (program.list_fold_block, 2)
            };
            let id = heap.allocate_function(
                Function {
                    block: fn_block,
                    arity,
                    method: true,
                    captured_this: Some(Value::Object(recv_id)),
                },
                None,
                Environment::default(),
            );
            let Some(Value::Object(_)) = stack.pop() else {
                unreachable!()
            };
            stack.push_raw(Value::Function(id));
            return Some((1, 0));
        }
        return None;
    }
    if obj.collection_kind == CollectionKind::Set
        && name == "toList"
        && active_type_trackers == 0
        && !profiling_enabled
        && obj.parent.is_none()
        && obj.instance_class.is_none()
        && obj.pair().is_none()
        && obj.reference().is_none()
        && obj.foreign_map_entry().is_none()
        && obj.map_key_order().is_none()
    {
        let skip = match (code.get(pc + 1), code.get(pc + 2), code.get(pc + 3)) {
            (
                Some(Instruction::PrepareMethodCall {
                    lookup,
                    arity: 0,
                    after_arguments: false,
                }),
                Some(Instruction::PrepareMethodCall {
                    lookup: l2,
                    arity: 0,
                    after_arguments: true,
                }),
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
            ) if *lookup == pc && *l2 == pc => 4,
            (
                Some(Instruction::PrepareMethodCall {
                    lookup, arity: 0, ..
                }),
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
                _,
            ) if *lookup == pc => 3,
            (
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
                _,
                _,
            ) => 2,
            _ => 0,
        };
        let frame = frames.last().unwrap();
        let exec_owner = if let Some(o) = frame.environment.executable_owner {
            Some(o)
        } else {
            if *cur_exec_block != block {
                *cur_exec_block = block;
                *cur_exec_root = executable_roots.get(&block).copied();
            }
            *cur_exec_root
        };
        if skip > 0
            && consumed + skip <= max_steps
            && obj.collection_members.len() == obj.length
            && obj.cache_slots.len() >= obj.collection_members.len()
            && exec_owner.is_some_and(|owner| {
                heap.existing_method_call_cache(owner, (block, pc))
                    .ok()
                    .flatten()
                    .is_some_and(|c| {
                        c.is_megamorphic() || c.contains_builtin_class(classes::BuiltinClass::Set)
                    })
            })
        {
            let mut values = Vec::with_capacity(obj.collection_members.len());
            let mut approx_bytes = obj
                .collection_members
                .len()
                .saturating_mul(std::mem::size_of::<Value>());
            let mut ok = true;
            for (idx, cm) in obj.collection_members.iter().enumerate() {
                if cm.kind != crate::heap::CollectionMemberKind::Element {
                    ok = false;
                    break;
                }
                let cached = if let Some(slot) = obj.cache_slots.get(idx)
                    && slot.key.entry
                    && slot.key.owner.is_none()
                    && !slot.key.method
                    && slot.key.name == cm.name
                {
                    Some(&slot.value)
                } else {
                    fast_lookup_cached(obj, None, &cm.name, true)
                };
                let Some(val) = cached else {
                    ok = false;
                    break;
                };
                if let Value::String(s) = val {
                    approx_bytes = approx_bytes.saturating_add(s.len_bytes());
                }
                values.push(val.clone());
            }
            if ok {
                heap.note_external_allocation(approx_bytes);
                let list_id = heap.allocate_strict_list(values);
                stack.pop();
                stack.push_raw(Value::Object(list_id));
                return Some((skip, 0));
            }
        }
        return None;
    }
    if obj.collection_kind == CollectionKind::Map
        && active_type_trackers == 0
        && obj.parent.is_none()
        && obj.instance_class.is_none()
        && obj.pair().is_none()
        && obj.reference().is_none()
        && obj.foreign_map_entry().is_none()
        && name.as_utf8_bytes() == Some(b"put")
    {
        let frame = frames.last().unwrap();
        let exec_owner = if let Some(o) = frame.environment.executable_owner {
            Some(o)
        } else {
            if *cur_exec_block != block {
                *cur_exec_block = block;
                *cur_exec_root = executable_roots.get(&block).copied();
            }
            *cur_exec_root
        };
        if exec_owner.is_some_and(|owner| {
            heap.existing_method_call_cache(owner, (block, pc))
                .ok()
                .flatten()
                .is_some_and(|c| {
                    c.is_megamorphic() || c.contains_builtin_class(classes::BuiltinClass::Map)
                })
        }) {
            if !profiling_enabled && !obj.has_object_collection_key && obj.map_key_order().is_none()
            {
                fn eval_simple<'a>(
                    instr: &'a Instruction,
                    locals: &'a [Value],
                ) -> Option<&'a Value> {
                    match instr {
                        Instruction::Constant(v) => Some(v),
                        Instruction::LoadLocal(depth) => depth
                            .checked_add(1)
                            .and_then(|off| locals.len().checked_sub(off))
                            .map(|idx| &locals[idx]),
                        _ => None,
                    }
                }
                let locals = &frame.environment.locals;
                // Pattern 1: `m.put(k, v)` with simple Constant/LoadLocal args (6 instructions)
                if consumed + 6 <= max_steps
                    && let (
                        Some(Instruction::PrepareMethodCall {
                            lookup: l1,
                            arity: 0,
                            after_arguments: false,
                        }),
                        Some(k_instr),
                        Some(v_instr),
                        Some(Instruction::PrepareMethodCall {
                            lookup: l2,
                            arity: 2,
                            after_arguments: true,
                        }),
                        Some(Instruction::Call {
                            arity: 2,
                            method: true,
                        }),
                    ) = (
                        code.get(pc + 1),
                        code.get(pc + 2),
                        code.get(pc + 3),
                        code.get(pc + 4),
                        code.get(pc + 5),
                    )
                    && *l1 == pc
                    && *l2 == pc
                    && let (Some(k_ref), Some(v_ref)) =
                        (eval_simple(k_instr, locals), eval_simple(v_instr, locals))
                    && matches!(k_ref, Value::String(_) | Value::Int(_) | Value::Bool(_))
                    && let Some(target) = fast_map_put_inline(
                        heap,
                        verified_strict_collections,
                        recv_id,
                        k_ref,
                        v_ref,
                    )
                {
                    stack.pop();
                    stack.push_raw(Value::Object(target));
                    return Some((6, 2));
                }
                // Pattern 2: `m.put(k, src[k2])` (e.g. `mergeMaps` / patch folds, 8 instructions)
                if consumed + 8 <= max_steps
                    && let (
                        Some(Instruction::PrepareMethodCall {
                            lookup: l1,
                            arity: 0,
                            after_arguments: false,
                        }),
                        Some(k_instr),
                        Some(Instruction::LoadLocal(src_depth)),
                        Some(sub_k_instr),
                        Some(Instruction::Subscript { .. }),
                        Some(Instruction::PrepareMethodCall {
                            lookup: l2,
                            arity: 2,
                            after_arguments: true,
                        }),
                        Some(Instruction::Call {
                            arity: 2,
                            method: true,
                        }),
                    ) = (
                        code.get(pc + 1),
                        code.get(pc + 2),
                        code.get(pc + 3),
                        code.get(pc + 4),
                        code.get(pc + 5),
                        code.get(pc + 6),
                        code.get(pc + 7),
                    )
                    && *l1 == pc
                    && *l2 == pc
                    && let (Some(k_ref), Some(sub_k_ref)) = (
                        eval_simple(k_instr, locals),
                        eval_simple(sub_k_instr, locals),
                    )
                    && matches!(k_ref, Value::String(_) | Value::Int(_) | Value::Bool(_))
                    && matches!(sub_k_ref, Value::String(_) | Value::Int(_) | Value::Bool(_))
                    && let Some(src_idx) = src_depth
                        .checked_add(1)
                        .and_then(|off| frame.environment.locals.len().checked_sub(off))
                    && let Value::Object(src_map_id) = frame.environment.locals[src_idx]
                    && let Ok(src_obj) = heap.get(src_map_id)
                    && src_obj.collection_kind == CollectionKind::Map
                    && src_obj.parent.is_none()
                    && !src_obj.has_object_collection_key
                    && src_obj.instance_class.is_none()
                    && src_obj.pair().is_none()
                    && src_obj.reference().is_none()
                    && src_obj.foreign_map_entry().is_none()
                    && let Ok(sub_hash) = equality::java_hash_on_heap(heap, sub_k_ref)
                {
                    let src_index = src_obj.map_index();
                    let found_val = src_index.candidates(sub_hash).find_map(|slot| {
                        src_index
                            .entry(slot)
                            .filter(|e| equality::same_key(heap, sub_k_ref, &e.key))
                            .map(|e| e.value.clone())
                    });
                    if let Some(val) = found_val
                        && let Some(target) = fast_map_put_inline(
                            heap,
                            verified_strict_collections,
                            recv_id,
                            k_ref,
                            &val,
                        )
                    {
                        stack.pop();
                        stack.push_raw(Value::Object(target));
                        return Some((8, 2));
                    }
                }
            }
            let id = heap.allocate_function(
                Function {
                    block: program.map_put_block,
                    arity: 2,
                    method: true,
                    captured_this: Some(Value::Object(recv_id)),
                },
                None,
                Environment::default(),
            );
            let Some(Value::Object(_)) = stack.pop() else {
                unreachable!()
            };
            stack.push_raw(Value::Function(id));
            return Some((1, 0));
        }
        return None;
    }
    if obj.collection_kind == CollectionKind::Map
        && active_type_trackers == 0
        && obj.parent.is_none()
        && !obj.has_object_collection_key
        && obj.instance_class.is_none()
        && obj.pair().is_none()
        && obj.reference().is_none()
        && obj.foreign_map_entry().is_none()
        && matches!(name.as_utf8_bytes(), Some(b"getOrNull" | b"containsKey"))
        && consumed + 5 <= max_steps
        && let (
            Some(Instruction::PrepareMethodCall {
                lookup: l1,
                arity: 0,
                after_arguments: false,
            }),
            Some(arg_instr),
            Some(Instruction::PrepareMethodCall {
                lookup: l2,
                arity: 1,
                after_arguments: true,
            }),
            Some(Instruction::Call {
                arity: 1,
                method: true,
            }),
        ) = (
            code.get(pc + 1),
            code.get(pc + 2),
            code.get(pc + 3),
            code.get(pc + 4),
        )
        && *l1 == pc
        && *l2 == pc
    {
        let frame = frames.last().unwrap();
        let exec_owner = if let Some(o) = frame.environment.executable_owner {
            Some(o)
        } else {
            if *cur_exec_block != block {
                *cur_exec_block = block;
                *cur_exec_root = executable_roots.get(&block).copied();
            }
            *cur_exec_root
        };
        let arg_ref = match arg_instr {
            Instruction::Constant(v) => Some(v),
            Instruction::LoadLocal(depth) => depth
                .checked_add(1)
                .and_then(|off| frame.environment.locals.len().checked_sub(off))
                .map(|idx| &frame.environment.locals[idx]),
            _ => None,
        };
        if let Some(key_ref) = arg_ref
            && matches!(key_ref, Value::String(_) | Value::Int(_) | Value::Bool(_))
            && exec_owner.is_some_and(|owner| {
                heap.existing_method_call_cache(owner, (block, pc))
                    .ok()
                    .flatten()
                    .is_some_and(|c| {
                        c.is_megamorphic() || c.contains_builtin_class(classes::BuiltinClass::Map)
                    })
            })
            && let Ok(hash) = equality::java_hash_on_heap(heap, key_ref)
        {
            let map_index = obj.map_index();
            let mut matched_slot = None;
            for slot in map_index.candidates(hash) {
                if let Some(entry) = map_index.entry(slot)
                    && equality::same_key(heap, key_ref, &entry.key)
                {
                    matched_slot = Some(slot);
                    break;
                }
            }
            let result = if name == "containsKey" {
                Some(Value::Bool(matched_slot.is_some()))
            } else if let Some(slot) = matched_slot {
                map_index.entry(slot).map(|entry| entry.value.clone())
            } else {
                Some(Value::Null)
            };
            if let Some(val) = result {
                stack.pop();
                stack.push_raw(val);
                return Some((5, 0));
            }
        }
        return None;
    }
    if obj.collection_kind == CollectionKind::Listing
        && name == "toList"
        && active_type_trackers == 0
        && obj.collection_cast().is_none()
        && obj.reference().is_none()
        && obj.pair().is_none()
        && obj.class_definition.is_none()
        && !obj.is_module
        && obj.foreign_map_entry().is_none()
        && !obj.has_object_collection_key
        && !obj.collection_members.is_empty()
        && obj.collection_members.len() <= 512
        && obj.collection_members.len() == obj.members.len()
        && collections::is_single_level_leaf_collection(heap, obj)
    {
        let skip = match (code.get(pc + 1), code.get(pc + 2), code.get(pc + 3)) {
            (
                Some(Instruction::PrepareMethodCall {
                    lookup,
                    arity: 0,
                    after_arguments: false,
                }),
                Some(Instruction::PrepareMethodCall {
                    lookup: l2,
                    arity: 0,
                    after_arguments: true,
                }),
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
            ) if *lookup == pc && *l2 == pc => 4,
            (
                Some(Instruction::PrepareMethodCall {
                    lookup, arity: 0, ..
                }),
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
                _,
            ) if *lookup == pc => 3,
            (
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
                _,
                _,
            ) => 2,
            _ => 0,
        };
        let frame = frames.last().unwrap();
        let exec_owner = if let Some(o) = frame.environment.executable_owner {
            Some(o)
        } else {
            if *cur_exec_block != block {
                *cur_exec_block = block;
                *cur_exec_root = executable_roots.get(&block).copied();
            }
            *cur_exec_root
        };
        if skip > 0
            && consumed + skip <= max_steps
            && (obj.cache_slots.len() >= obj.collection_members.len()
                || !obj.member_values.is_empty())
            && exec_owner.is_some_and(|owner| {
                heap.existing_method_call_cache(owner, (block, pc))
                    .ok()
                    .flatten()
                    .is_some_and(|c| {
                        c.is_megamorphic()
                            || c.contains_builtin_class(classes::BuiltinClass::Listing)
                    })
            })
        {
            let mut values = Vec::with_capacity(obj.collection_members.len());
            let mut approx_bytes = obj
                .collection_members
                .len()
                .saturating_mul(std::mem::size_of::<Value>());
            let mut ok = true;
            for idx in 0..obj.collection_members.len() {
                let cm = &obj.collection_members[idx];
                let m = &obj.members[idx];
                if cm.kind == crate::heap::CollectionMemberKind::Element
                    && !m.local
                    && !m.method
                    && !m.hidden()
                    && !m.external()
                    && !m.definition()
                {
                    let val_opt = if let Some(slot) = obj.cache_slots.get(idx)
                        && slot.key.entry
                        && slot.key.owner.is_none()
                        && !slot.key.method
                        && slot.key.name == cm.name
                    {
                        Some(&slot.value)
                    } else {
                        fast_lookup_cached(obj, None, &cm.name, true).or_else(|| {
                            (m.code == usize::MAX && m.ty.is_none()).then(|| {
                                obj.member_values.get(&CacheKey {
                                    owner: None,
                                    name: cm.name.clone(),
                                    method: false,
                                    entry: true,
                                })
                            })?
                        })
                    };
                    if let Some(val) = val_opt {
                        if let Value::String(s) = val {
                            approx_bytes = approx_bytes.saturating_add(s.len_bytes());
                        }
                        values.push(val.clone());
                    } else {
                        ok = false;
                        break;
                    }
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                heap.note_external_allocation(approx_bytes);
                let list_id = heap.allocate_strict_list(values);
                stack.pop();
                stack.push_raw(Value::Object(list_id));
                return Some((skip, 0));
            }
        }
    }
    if matches!(
        obj.collection_kind,
        CollectionKind::Dynamic | CollectionKind::Mapping
    ) && name == "toMap"
        && active_type_trackers == 0
        && !profiling_enabled
        && obj.collection_cast().is_none()
        && obj.reference().is_none()
        && obj.pair().is_none()
        && obj.class_definition.is_none()
        && obj.instance_class.is_none_or(|cls| {
            heap.get_class(cls).ok().is_some_and(|c| {
                heap.get(c.prototype).ok().is_some_and(|p| {
                    matches!(p.builtin_type(), Some(TypeCheck::Collection(k)) if *k == obj.collection_kind)
                })
            })
        })
        && !obj.is_module
        && obj.foreign_map_entry().is_none()
        && !obj.has_object_collection_key
        && obj.members.len() <= 256
        && obj.collection_members.len() == obj.members.len()
        && collections::is_single_level_leaf_collection(heap, obj)
    {
        let skip = match (code.get(pc + 1), code.get(pc + 2), code.get(pc + 3)) {
            (
                Some(Instruction::PrepareMethodCall {
                    lookup,
                    arity: 0,
                    after_arguments: false,
                }),
                Some(Instruction::PrepareMethodCall {
                    lookup: l2,
                    arity: 0,
                    after_arguments: true,
                }),
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
            ) if *lookup == pc && *l2 == pc => 4,
            (
                Some(Instruction::PrepareMethodCall {
                    lookup, arity: 0, ..
                }),
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
                _,
            ) if *lookup == pc => 3,
            (
                Some(Instruction::Call {
                    arity: 0,
                    method: true,
                }),
                _,
                _,
            ) => 2,
            _ => 0,
        };
        let frame = frames.last().unwrap();
        let exec_owner = if let Some(o) = frame.environment.executable_owner {
            Some(o)
        } else {
            if *cur_exec_block != block {
                *cur_exec_block = block;
                *cur_exec_root = executable_roots.get(&block).copied();
            }
            *cur_exec_root
        };
        let expected_builtin = if obj.collection_kind == CollectionKind::Dynamic {
            classes::BuiltinClass::Dynamic
        } else {
            classes::BuiltinClass::Mapping
        };
        if skip > 0
            && consumed + skip <= max_steps
            && exec_owner.is_some_and(|owner| {
                heap.existing_method_call_cache(owner, (block, pc))
                    .ok()
                    .flatten()
                    .is_some_and(|c| c.is_megamorphic() || c.contains_builtin_class(expected_builtin))
            })
        {
            let mut entries: Vec<(Value, Value)> = Vec::with_capacity(obj.members.len());
            let mut ok = true;
            for (idx, m) in obj.members.iter().enumerate() {
                if m.local || m.method {
                    continue;
                }
                let cm = &obj.collection_members[idx];
                if cm.name != m.name || (cm.kind != crate::heap::CollectionMemberKind::Property) != m.entry
                {
                    ok = false;
                    break;
                }
                if m.hidden()
                    || m.external()
                    || m.definition()
                    || m.abstract_member()
                    || (!m.entry && m.name == "default")
                {
                    continue;
                }
                if cm.kind == crate::heap::CollectionMemberKind::Element {
                    if !obj.forced {
                        ok = false;
                        break;
                    }
                    continue;
                }
                if !matches!(cm.key, Value::String(_) | Value::Int(_) | Value::Bool(_)) {
                    ok = false;
                    break;
                }
                let cached = if let Some(slot) = obj.cache_slots.get(idx)
                    && slot.key.entry == m.entry
                    && slot.key.owner.is_none()
                    && !slot.key.method
                    && slot.key.name == cm.name
                {
                    Some(&slot.value)
                } else {
                    fast_lookup_cached(obj, None, &cm.name, m.entry).or_else(|| {
                        (m.code == usize::MAX && m.ty.is_none()).then(|| {
                            obj.member_values.get(&CacheKey {
                                owner: None,
                                name: cm.name.clone(),
                                method: false,
                                entry: m.entry,
                            })
                        })?
                    })
                };
                let Some(val) = cached else {
                    ok = false;
                    break;
                };
                entries.push((cm.key.clone(), val.clone()));
            }
            if ok {
                let mut map_index = crate::strict_map::MapIndex::default();
                let mut all_str_keys = true;
                let mut all_str_vals = true;
                let mut all_int_vals = true;
                let mut approx_bytes = entries
                    .len()
                    .saturating_mul(std::mem::size_of::<Value>() * 2);
                for (key, value) in entries {
                    let Ok(key_hash) = equality::java_hash_on_heap(heap, &key) else {
                        ok = false;
                        break;
                    };
                    let duplicate = map_index.assoc_candidates(key_hash).any(|slot| {
                        map_index
                            .entry(slot)
                            .is_some_and(|e| equality::same_key(heap, &key, &e.key))
                    });
                    if duplicate {
                        ok = false;
                        break;
                    }
                    if let Value::String(s) = &key {
                        approx_bytes = approx_bytes.saturating_add(s.len_bytes());
                    } else {
                        all_str_keys = false;
                    }
                    if let Value::String(s) = &value {
                        approx_bytes = approx_bytes.saturating_add(s.len_bytes());
                        all_int_vals = false;
                    } else if matches!(value, Value::Int(_)) {
                        all_str_vals = false;
                    } else {
                        all_str_vals = false;
                        all_int_vals = false;
                    }
                    if map_index
                        .insert_map_entry(key_hash, true, key, value, |existing_key| {
                            equality::java_hash_on_heap(heap, existing_key)
                        })
                        .is_err()
                    {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    let length = map_index.insertion_order().len();
                    heap.note_external_allocation(approx_bytes);
                    let map_id = heap.allocate(Object {
                        collection_kind: CollectionKind::Map,
                        length,
                        has_object_collection_key: false,
                        map_index: Some(Box::new(map_index)),
                        ..Default::default()
                    });
                    if all_str_keys && length > 0 && verified_strict_collections.len() < 16384 {
                        verified_strict_collections
                            .insert((map_id, FastStrictTypeKey::MapStrAny), ());
                        if all_str_vals {
                            verified_strict_collections
                                .insert((map_id, FastStrictTypeKey::MapStrStr), ());
                        } else if all_int_vals {
                            verified_strict_collections
                                .insert((map_id, FastStrictTypeKey::MapStrInt), ());
                        }
                    }
                    stack.pop();
                    stack.push_raw(Value::Object(map_id));
                    return Some((skip, 0));
                }
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments, clippy::vec_box)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn poll_fast_prepare_method_call(
    lookup: usize,
    arity: usize,
    after_arguments: bool,
    code: &[Instruction],
    block: usize,
    frames: &[Box<Frame>],
    stack: &identity::OperandStack,
    heap: &Heap,
    executable_roots: &ExecutableRoots,
    cur_exec_block: &mut usize,
    cur_exec_root: &mut Option<ExecutableOwnerId>,
    prep_method_cache: &mut [Option<(ExecutableOwnerId, usize, usize, ObjectId)>; 4],
    prep_method_next: &mut usize,
) -> bool {
    if stack.len() <= arity {
        return false;
    }
    let Some(Value::Function(function_id)) = stack.get(stack.len() - arity - 1) else {
        return false;
    };
    let Ok(obj) = heap.get(*function_id) else {
        return false;
    };
    let has_method = obj.function.as_ref().is_none_or(|f| f.method);
    if !has_method {
        return true;
    }
    let has_receiver = obj.native_function().is_some()
        || obj
            .function
            .as_ref()
            .is_some_and(|f| f.captured_this.is_some())
        || obj.environment.this_value.is_some();
    if !has_receiver {
        return true;
    }
    match code.get(lookup) {
        Some(Instruction::GetMethodProperty {
            owner_depth, local, ..
        }) => {
            let Some(&scope) = frames.last().unwrap().environment.scopes.get(*owner_depth) else {
                return false;
            };
            let Ok(owner_obj) = heap.get(scope.owner) else {
                return false;
            };
            let Some(class) = owner_obj.class_definition.as_ref() else {
                return true;
            };
            let direct = *local || !(class.open || class.abstract_);
            if !direct {
                return false;
            }
            if !after_arguments {
                return true;
            }
            if let Some((decl_owner, decl_code)) = obj.method_declaration
                && heap
                    .get(decl_owner)
                    .is_ok_and(|o| o.member_deprecations_contains(&decl_code))
            {
                return false;
            }
            true
        }
        Some(Instruction::GetMethod(_) | Instruction::GetImplicitMethod(_)) => {
            if after_arguments {
                return true;
            }
            let frame = frames.last().unwrap();
            if frame.method_call_site.is_some() {
                return false;
            }
            if let Some((decl_owner, decl_code)) = obj.method_declaration
                && heap
                    .get(decl_owner)
                    .is_ok_and(|o| o.member_deprecations_contains(&decl_code))
            {
                return false;
            }
            let recv_val = obj
                .native_function()
                .map(|n| &n.receiver)
                .or_else(|| obj.function.as_ref().and_then(|f| f.captured_this.as_ref()))
                .or(obj.environment.this_value.as_ref());
            let Some(recv_val) = recv_val else {
                return false;
            };
            let exec_owner = if let Some(o) = frame.environment.executable_owner {
                Some(o)
            } else {
                if *cur_exec_block != block {
                    *cur_exec_block = block;
                    *cur_exec_root = executable_roots.get(&block).copied();
                }
                *cur_exec_root
            };
            let Some(owner) = exec_owner else {
                return false;
            };
            match recv_val {
                Value::Object(recv_id) => {
                    let Ok(recv_obj) = heap.get(*recv_id) else {
                        return false;
                    };
                    if let Some(recv_cls) = recv_obj.instance_class {
                        let key = Some((owner, block, lookup, recv_cls));
                        if prep_method_cache[0] == key
                            || prep_method_cache[1] == key
                            || prep_method_cache[2] == key
                            || prep_method_cache[3] == key
                        {
                            return true;
                        }
                        if heap
                            .existing_method_call_cache(owner, (block, lookup))
                            .ok()
                            .flatten()
                            .is_some_and(|c| {
                                c.is_megamorphic() || c.contains_declared_class(recv_cls)
                            })
                        {
                            prep_method_cache[*prep_method_next] = key;
                            *prep_method_next = (*prep_method_next + 1) & 3;
                            true
                        } else {
                            false
                        }
                    } else if recv_obj.class_definition.is_none()
                        && !recv_obj.is_module
                        && recv_obj.pair().is_none()
                        && recv_obj.reference().is_none()
                        && recv_obj.foreign_map_entry().is_none()
                    {
                        let builtin_cls = match recv_obj.collection_kind {
                            CollectionKind::List if recv_obj.parent.is_none() => {
                                Some(classes::BuiltinClass::List)
                            }
                            CollectionKind::Map if recv_obj.parent.is_none() => {
                                Some(classes::BuiltinClass::Map)
                            }
                            CollectionKind::Set if recv_obj.parent.is_none() => {
                                Some(classes::BuiltinClass::Set)
                            }
                            CollectionKind::Mapping
                            | CollectionKind::Listing
                            | CollectionKind::Dynamic
                                if recv_obj.parent.is_none_or(|p| {
                                    heap.get_fast(p).is_some_and(|pobj| {
                                        matches!(
                                            pobj.builtin_type(),
                                            Some(TypeCheck::Collection(_))
                                        )
                                    })
                                }) =>
                            {
                                Some(match recv_obj.collection_kind {
                                    CollectionKind::Mapping => classes::BuiltinClass::Mapping,
                                    CollectionKind::Listing => classes::BuiltinClass::Listing,
                                    _ => classes::BuiltinClass::Dynamic,
                                })
                            }
                            _ => None,
                        };
                        builtin_cls.is_some_and(|builtin_cls| {
                            heap.existing_method_call_cache(owner, (block, lookup))
                                .ok()
                                .flatten()
                                .is_some_and(|c| {
                                    c.is_megamorphic() || c.contains_builtin_class(builtin_cls)
                                })
                        })
                    } else {
                        false
                    }
                }
                Value::String(_) | Value::Int(_) | Value::Float(_) | Value::Bool(_) => {
                    let builtin_cls = match recv_val {
                        Value::String(_) => classes::BuiltinClass::String,
                        Value::Int(_) => classes::BuiltinClass::Int,
                        Value::Float(_) => classes::BuiltinClass::Float,
                        Value::Bool(_) => classes::BuiltinClass::Boolean,
                        _ => unreachable!(),
                    };
                    heap.existing_method_call_cache(owner, (block, lookup))
                        .ok()
                        .flatten()
                        .is_some_and(|c| {
                            c.is_megamorphic() || c.contains_builtin_class(builtin_cls)
                        })
                }
                _ => false,
            }
        }
        _ => false,
    }
}

#[cfg_attr(not(target_arch = "wasm32"), inline)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn is_non_capturing_lambda(code: &[Instruction], arity: usize) -> bool {
    if code.is_empty() || code.len() > 32 {
        return false;
    }
    for ins in code {
        match ins {
            Instruction::Observe(_) | Instruction::ObserveNativeLiteral { .. } => {}
            Instruction::LoadLocal(d) if *d < arity => {}
            Instruction::BindLocal { depth: Some(d), ty }
                if *d < arity
                    && matches!(
                        ty.resolved(),
                        TypeCheck::Any
                            | TypeCheck::Unknown
                            | TypeCheck::Int
                            | TypeCheck::Float
                            | TypeCheck::Boolean
                            | TypeCheck::String
                            | TypeCheck::Number
                            | TypeCheck::NonNull
                    ) => {}
            Instruction::Constant(
                Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::String(_),
            )
            | Instruction::GetMember(_)
            | Instruction::Add
            | Instruction::AddIntConstant(_)
            | Instruction::Subtract
            | Instruction::Multiply
            | Instruction::Divide
            | Instruction::IntegerDivide
            | Instruction::Remainder
            | Instruction::Less
            | Instruction::LessEqual
            | Instruction::Greater
            | Instruction::GreaterEqual
            | Instruction::Equal
            | Instruction::NotEqual
            | Instruction::Negate
            | Instruction::Not
            | Instruction::Return => {}
            Instruction::CheckType(ty)
                if matches!(
                    ty.resolved(),
                    TypeCheck::Any
                        | TypeCheck::Unknown
                        | TypeCheck::Int
                        | TypeCheck::Float
                        | TypeCheck::Boolean
                        | TypeCheck::String
                        | TypeCheck::Number
                        | TypeCheck::NonNull
                ) => {}
            _ => return false,
        }
    }
    true
}

#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn fast_lookup_cached<'a>(
    obj: &'a Object,
    owner: Option<ObjectId>,
    name: &PklString,
    method: bool,
) -> Option<&'a Value> {
    if obj.cache_index.is_rehash_incomplete() {
        return None;
    }
    if obj.cache_map.is_empty() && !obj.has_evaluating_keys() {
        for slot in obj.cache_slots.iter().rev() {
            if !slot.key.entry
                && slot.key.method == method
                && slot.key.owner == owner
                && slot.key.name == *name
            {
                return Some(&slot.value);
            }
        }
        return None;
    }
    let key = CacheKey {
        entry: false,
        owner,
        name: name.clone(),
        method,
    };
    obj.cache_get_completed(&key)
}

#[inline]
fn format_i64_buf(n: i64, buf: &mut [u8; 24]) -> &str {
    if n == 0 {
        return "0";
    }
    let mut pos = buf.len();
    let neg = n < 0;
    let mut mag: u64 = if neg {
        n.wrapping_neg() as u64
    } else {
        n as u64
    };
    while mag > 0 {
        pos -= 1;
        buf[pos] = b'0' + (mag % 10) as u8;
        mag /= 10;
    }
    if neg {
        pos -= 1;
        buf[pos] = b'-';
    }
    std::str::from_utf8(&buf[pos..]).expect("ASCII decimal integer")
}

#[cfg_attr(not(target_arch = "wasm32"), inline)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn format_i64_pkl_string(n: i64) -> PklString {
    let mut buf = [0u8; 24];
    PklString::from(format_i64_buf(n, &mut buf))
}

/// Cap on total UTF-8/UTF-16 byte length produced by string concatenation or
/// interpolation (`+`, `"\(...)"`) so exponential `s = s + s` chains fail cleanly
/// with a `RuntimeError` instead of aborting the host process via OOM.
const MAX_STRING_CONCAT_BYTES: usize = 128 * 1024 * 1024;

#[cfg_attr(not(target_arch = "wasm32"), inline)]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn finish_interpolation_on_stack(
    stack: &mut identity::OperandStack,
    count: usize,
    scratch: &mut String,
) -> Result<(), RuntimeError> {
    if count == 0 {
        stack.push_raw(Value::string(""));
        return Ok(());
    }
    let start = stack
        .len()
        .checked_sub(count)
        .ok_or_else(|| invalid("interpolation stack underflow"))?;
    let mut total_bytes = 0usize;
    let mut all_utf8 = true;
    for v in &stack[start..] {
        match v {
            Value::String(s) => {
                total_bytes = total_bytes.saturating_add(s.len_bytes());
                if s.as_str().is_none() {
                    all_utf8 = false;
                }
            }
            Value::Int(_) => {
                total_bytes = total_bytes.saturating_add(20);
            }
            _ => {
                all_utf8 = false;
            }
        }
        if total_bytes > MAX_STRING_CONCAT_BYTES {
            return Err(RuntimeError::new(
                ErrorKind::Type,
                "String length exceeds maximum supported size.",
            ));
        }
    }
    if all_utf8 {
        scratch.clear();
        let mut num_buf = [0u8; 24];
        for v in &stack[start..] {
            match v {
                Value::String(s) => scratch.push_str(s.as_str().unwrap()),
                Value::Int(n) => scratch.push_str(format_i64_buf(n.get(), &mut num_buf)),
                _ => unreachable!(),
            }
        }
        let result = PklString::from(scratch.as_str());
        stack.truncate(start);
        stack.push_raw(Value::String(result));
        return Ok(());
    }
    let mut builder = crate::pkl_string::PklStringBuilder::default();
    for v in &stack[start..] {
        match v {
            Value::String(s) => builder.push_value(s),
            Value::Int(n) => builder.push_value(&format_i64_pkl_string(n.get())),
            _ => return Err(invalid("unchecked interpolation part")),
        }
    }
    stack.truncate(start);
    stack.push_raw(Value::String(builder.finish()));
    Ok(())
}

fn invalid_supertype(label: &PklString) -> RuntimeError {
    RuntimeError::new(
        ErrorKind::Type,
        PklString::from("`")
            .concat(label)
            .concat(&"` is not a valid supertype.".into()),
    )
}

fn invalid(message: &str) -> RuntimeError {
    RuntimeError::new(ErrorKind::InvalidBytecode, message)
}

fn binary(
    instruction: &Instruction,
    left: Value,
    right: Value,
    heap: &Heap,
    module: &PklString,
) -> Result<Value, RuntimeError> {
    if matches!(instruction, Instruction::Equal | Instruction::NotEqual) {
        let equal = match (&left, &right) {
            (Value::Int(a), Value::Float(b)) => a.get() as f64 == **b,
            (Value::Float(a), Value::Int(b)) => *a == b.get() as f64,
            (Value::Object(_), Value::Object(_)) => {
                return Err(RuntimeError::new(
                    ErrorKind::Unsupported,
                    "structural object equality is not implemented",
                ));
            }
            _ => left == right,
        };
        return Ok(Value::Bool(
            if matches!(instruction, Instruction::NotEqual) {
                !equal
            } else {
                equal
            },
        ));
    }
    if let Some(value) = duration::binary(instruction, &left, &right)? {
        return Ok(value);
    }
    if let Some(value) = data_size::binary(instruction, &left, &right)? {
        return Ok(value);
    }
    match (left, right) {
        (Value::Int(left), Value::Int(right)) => Ok(match instruction {
            Instruction::Add => Value::Int(
                crate::numeric::add(*left, *right)
                    .map_err(numeric_error)?
                    .into(),
            ),
            Instruction::Subtract => Value::Int(
                crate::numeric::subtract(*left, *right)
                    .map_err(numeric_error)?
                    .into(),
            ),
            Instruction::Multiply => Value::Int(
                crate::numeric::multiply(*left, *right)
                    .map_err(numeric_error)?
                    .into(),
            ),
            Instruction::Divide => Value::Float((left.get() as f64 / right.get() as f64).into()),
            Instruction::Less => Value::Bool(left < right),
            Instruction::LessEqual => Value::Bool(left <= right),
            Instruction::Greater => Value::Bool(left > right),
            Instruction::GreaterEqual => Value::Bool(left >= right),
            Instruction::IntegerDivide => Value::Int(
                crate::numeric::divide(*left, *right)
                    .map_err(numeric_error)?
                    .into(),
            ),
            Instruction::Remainder if right.get() == 0 => {
                return Err(RuntimeError::foreign(
                    crate::java_exception::provenance::ForeignOperation::IntegerRemainderByZero {
                        dividend: left.get(),
                    },
                    "Integer remainder by zero requires foreign-exception projection.",
                ));
            }
            Instruction::Remainder => Value::Int(
                crate::numeric::remainder(*left, *right)
                    .map_err(numeric_error)?
                    .into(),
            ),
            Instruction::Power if right >= 0 => {
                Value::Int(integer_power(*left, right.get() as u64)?.into())
            }
            Instruction::Power => {
                Value::Float(float_power(left.get() as f64, right.get() as f64).into())
            }
            _ => return Err(invalid("invalid binary instruction")),
        }),
        (Value::Bytes(left), Value::Bytes(right)) if matches!(instruction, Instruction::Add) => {
            Ok(Value::Bytes(left.try_concatenate(&right)?))
        }
        (Value::String(left), Value::String(right)) if matches!(instruction, Instruction::Add) => {
            if left.len_bytes().saturating_add(right.len_bytes()) > MAX_STRING_CONCAT_BYTES {
                return Err(RuntimeError::new(
                    ErrorKind::Type,
                    "String length exceeds maximum supported size.",
                ));
            }
            Ok(Value::string(left.concat(&right)))
        }
        (Value::String(left), Value::String(right)) => {
            let order = left.encode_utf16().cmp(right.encode_utf16());
            Ok(Value::Bool(match instruction {
                Instruction::Less => order.is_lt(),
                Instruction::LessEqual => order.is_le(),
                Instruction::Greater => order.is_gt(),
                Instruction::GreaterEqual => order.is_ge(),
                _ => {
                    return Err(binary_error(
                        operator_name(instruction),
                        &Value::String(left),
                        &Value::String(right),
                        heap,
                        module,
                    )?);
                }
            }))
        }
        (Value::Int(left), Value::Float(right)) => {
            float_binary(instruction, left.get() as f64, *right)
        }
        (Value::Float(left), Value::Int(right)) => {
            float_binary(instruction, *left, right.get() as f64)
        }
        (Value::Float(left), Value::Float(right)) => float_binary(instruction, *left, *right),
        (left, right) => Err(binary_error(
            operator_name(instruction),
            &left,
            &right,
            heap,
            module,
        )?),
    }
}

fn float_binary(instruction: &Instruction, left: f64, right: f64) -> Result<Value, RuntimeError> {
    Ok(match instruction {
        Instruction::Add => Value::Float((left + right).into()),
        Instruction::Subtract => Value::Float((left - right).into()),
        Instruction::Multiply => Value::Float((left * right).into()),
        Instruction::Divide => Value::Float((left / right).into()),
        Instruction::Less => Value::Bool(left < right),
        Instruction::LessEqual => Value::Bool(left <= right),
        Instruction::Greater => Value::Bool(left > right),
        Instruction::GreaterEqual => Value::Bool(left >= right),
        Instruction::Remainder => Value::Float((left % right).into()),
        Instruction::Power => Value::Float(float_power(left, right).into()),
        Instruction::IntegerDivide => {
            let result = (left / right).trunc();
            if !result.is_finite()
                || !(-9223372036854775808.0..9223372036854775808.0).contains(&result)
            {
                return Err(RuntimeError::new(
                    ErrorKind::Arithmetic,
                    if left.is_finite() {
                        format!(
                            "Cannot convert Float `{}` to Int because it is too large.",
                            crate::numeric::double_to_string(left)
                        )
                    } else {
                        format!(
                            "Cannot convert non-finite Float `{}` to Int.",
                            crate::numeric::double_to_string(left)
                        )
                    },
                ));
            }
            Value::Int((result as i64).into())
        }
        _ => return Err(invalid("invalid numeric instruction")),
    })
}

fn integer_power(mut base: i64, mut exponent: u64) -> Result<i64, RuntimeError> {
    let mut result = 1;
    while exponent != 0 {
        if exponent & 1 != 0 {
            result = crate::numeric::multiply(result, base).map_err(numeric_error)?;
        }
        exponent >>= 1;
        if exponent != 0 {
            base = crate::numeric::multiply(base, base).map_err(numeric_error)?;
        }
    }
    Ok(result)
}

fn numeric_error(error: crate::numeric::NumericError) -> RuntimeError {
    RuntimeError::new(
        ErrorKind::Arithmetic,
        match error {
            crate::numeric::NumericError::IntegerOverflow => "Integer overflow.",
            crate::numeric::NumericError::DivisionByZero => "Division by zero.",
        },
    )
}

/// Compile the bounded frontend. Static name decisions come exclusively from its resolver.
pub fn compile_module(
    resolved: &crate::resolver::ResolvedModule,
) -> Result<Arc<Program>, RuntimeError> {
    compile_module_with_options(
        resolved,
        CompileOptions {
            fuse_constant_add: true,
        },
    )
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CompileOptions {
    pub fuse_constant_add: bool,
}

pub fn compile_module_with_options(
    resolved: &crate::resolver::ResolvedModule,
    options: CompileOptions,
) -> Result<Arc<Program>, RuntimeError> {
    compile_module_configured(resolved, options, false)
}

pub fn compile_module_with_power_assertions(
    resolved: &crate::resolver::ResolvedModule,
) -> Result<Arc<Program>, RuntimeError> {
    compile_module_configured(
        resolved,
        CompileOptions {
            fuse_constant_add: true,
        },
        true,
    )
}

fn compile_module_configured(
    resolved: &crate::resolver::ResolvedModule,
    options: CompileOptions,
    instrument: bool,
) -> Result<Arc<Program>, RuntimeError> {
    let mut program = Program::new(Vec::new());
    compile_unit_into(&mut program, resolved, options, instrument, None, None)?;
    program.blocks.freeze_prepared_segments();
    program.metadata.freeze_prepared_segments();
    program.objects.freeze_prepared_segments();
    program.units.freeze_prepared_segments();
    program.type_recipes.freeze_prepared_segments();
    Ok(Arc::new(program))
}

fn compile_unit_into(
    program: &mut Program,
    resolved: &crate::resolver::ResolvedModule,
    options: CompileOptions,
    instrument: bool,
    source: Option<Arc<crate::value::RuntimeSource>>,
    identity: Option<crate::modules::ModuleIdentity>,
) -> Result<crate::modules::UnitId, RuntimeError> {
    compile_unit_into_with_syntax(
        program, resolved, None, None, options, instrument, source, identity, false,
    )
}

#[allow(clippy::too_many_arguments)]
fn compile_unit_into_with_syntax(
    program: &mut Program,
    resolved: &crate::resolver::ResolvedModule,
    cached_resolved: Option<Arc<crate::resolver::ResolvedModule>>,
    cached_syntax: Option<Arc<crate::syntax::Module>>,
    options: CompileOptions,
    instrument: bool,
    source: Option<Arc<crate::value::RuntimeSource>>,
    identity: Option<crate::modules::ModuleIdentity>,
    pure_standard_host: bool,
) -> Result<crate::modules::UnitId, RuntimeError> {
    // Fast single-pass path for pure standard Hosts when every import step in
    // `resolved.preparation` is a clean, non-glob, non-triple-dot, non-package
    // `file:///` or `pkl:` URI whose inferred clause name matches the parsed member name.
    if pure_standard_host
        && resolved.preparation_is_evaluation
        && resolved.preparation_failure.is_none()
        && !resolved.preparation.is_empty()
        && let Some(id) = identity.as_ref()
        && id
            .original_uri
            .as_str()
            .is_some_and(crate::host::resources::is_clean_file_uri)
    {
        let mut prepared: BTreeMap<Span, (PklString, PklString)> = BTreeMap::new();
        let mut all_clean = true;
        for step in &resolved.preparation {
            let crate::resolver::AstPreparation::Import {
                uri,
                span,
                clause,
                glob,
                ..
            } = step;
            if *glob || uri.starts_with("@") || uri.starts_with("...") {
                all_clean = false;
                break;
            }
            if !matches!(crate::host::resources::import_triple_path(uri), Ok(None)) {
                all_clean = false;
                break;
            }
            let Ok(resolved_uri) =
                crate::host::resources::resolve_module_key_uri(uri, &id.original_uri)
            else {
                all_clean = false;
                break;
            };
            let is_clean_target = resolved_uri
                .as_str()
                .is_some_and(crate::host::resources::is_clean_file_uri)
                || (resolved_uri.starts_with("pkl:")
                    && crate::host::resources::validate_module_key_uri(&resolved_uri).is_ok());
            if !is_clean_target {
                all_clean = false;
                break;
            }
            let Ok((abs, orig)) = crate::host::resources::prepare_module_uri(&resolved_uri, None)
            else {
                all_clean = false;
                break;
            };
            if *clause {
                // On `pure_standard_host`, `is_clean_file_uri` (`StandardFile`) and `pkl:`
                // (`StandardLibrary`) always have `hasFragmentPaths == false`.
                let Some(member) = resolved.module.members.iter().find(|m| {
                    matches!(
                        &m.expr.kind,
                        crate::syntax::ExprKind::Import {
                            uri_span,
                            clause_alias: Some(_),
                            ..
                        } if *uri_span == *span
                    )
                }) else {
                    all_clean = false;
                    break;
                };
                if let crate::syntax::ExprKind::Import {
                    clause_alias: Some(None),
                    ..
                } = &member.expr.kind
                {
                    let Ok(inferred) = crate::host::resources::infer_module_name(&orig, false)
                    else {
                        all_clean = false;
                        break;
                    };
                    if member.name != inferred {
                        all_clean = false;
                        break;
                    }
                }
            }
            prepared.insert(*span, (abs, orig));
        }
        if all_clean {
            let unit = compile_unit_body_at_with_syntax(
                None,
                program,
                resolved,
                cached_syntax,
                true,
                options,
                instrument,
                source,
                identity,
            )?;
            program.update_import_uris(unit, |span| prepared.get(&span));
            program.units[unit.0 as usize].import_order.clear();
            return Ok(unit);
        }
    }
    if resolved.preparation_is_evaluation
        && resolved.preparation.iter().any(|step| {
            matches!(
                step,
                crate::resolver::AstPreparation::Import { clause: true, .. }
            )
        })
    {
        let shell_decl = resolved.module.declaration.as_ref().map(|d| {
            let mut decl = d.clone();
            decl.annotations.clear();
            decl.parent = None;
            decl.modifiers.clear();
            decl
        });
        let shell = crate::resolver::ResolvedModule {
            module: Arc::new(crate::syntax::Module {
                source: resolved.module.source.clone(),
                declaration: shell_decl,
                members: Vec::new(),
                deferred_diagnostics: Vec::new(),
                folded_integer_spans: BTreeMap::new(),
                interpolation_spans: BTreeMap::new(),
            }),
            standard_library: resolved.standard_library,
            preparation: resolved
                .preparation
                .iter()
                .filter(|step| {
                    matches!(
                        step,
                        crate::resolver::AstPreparation::Import { clause: true, .. }
                    )
                })
                .cloned()
                .collect(),
            preparation_is_evaluation: resolved.preparation_is_evaluation,
            function_owners: Default::default(),
            preparation_failure: None,
            names: Default::default(),
            const_names: Default::default(),
            custom_this: Default::default(),
            custom_functions: Default::default(),
            this_type_classes: Default::default(),
            module_type_warnings: Vec::new(),
        };
        let unit = compile_unit_body(program, &shell, options, instrument, source, identity)?;
        program.units[unit.0 as usize].build = Some(modules::ModuleBuild {
            module: cached_syntax.unwrap_or_else(|| Arc::clone(&resolved.module)),
            resolved: cached_resolved,
            name_changed: false,
            options,
            instrument,
            prepared: BTreeMap::new(),
        });
        return Ok(unit);
    }
    if resolved.preparation_failure.is_none() {
        return compile_unit_body_at_with_syntax(
            None,
            program,
            resolved,
            cached_syntax,
            false,
            options,
            instrument,
            source,
            identity,
        );
    }
    // Rejected ASTs never publish or execute partially resolved guest members.
    // Their initializer only replays the observed construction prefix and fails.
    let mut rejected = resolved.clone();
    let rejected_mod = Arc::make_mut(&mut rejected.module);
    rejected_mod.members.clear();
    rejected_mod.deferred_diagnostics.clear();
    if let Some(declaration) = &mut rejected_mod.declaration {
        declaration.annotations.clear();
        declaration.parent = None;
        declaration.modifiers.clear();
    }
    rejected.preparation.clear();
    rejected.preparation_failure = None;
    let unit = compile_unit_body(program, &rejected, options, instrument, source, identity)?;
    program.units[unit.0 as usize].import_order = uri_resolution::module_import_order(resolved);
    Ok(unit)
}

fn compile_unit_body(
    program: &mut Program,
    resolved: &crate::resolver::ResolvedModule,
    options: CompileOptions,
    instrument: bool,
    source: Option<Arc<crate::value::RuntimeSource>>,
    identity: Option<crate::modules::ModuleIdentity>,
) -> Result<crate::modules::UnitId, RuntimeError> {
    compile_unit_body_at(
        None, program, resolved, options, instrument, source, identity,
    )
}

fn compile_unit_body_at(
    replacement: Option<crate::modules::UnitId>,
    program: &mut Program,
    resolved: &crate::resolver::ResolvedModule,
    options: CompileOptions,
    instrument: bool,
    source: Option<Arc<crate::value::RuntimeSource>>,
    identity: Option<crate::modules::ModuleIdentity>,
) -> Result<crate::modules::UnitId, RuntimeError> {
    compile_unit_body_at_with_syntax(
        replacement,
        program,
        resolved,
        None,
        false,
        options,
        instrument,
        source,
        identity,
    )
}

#[allow(clippy::too_many_arguments)]
fn compile_unit_body_at_with_syntax(
    replacement: Option<crate::modules::UnitId>,
    program: &mut Program,
    resolved: &crate::resolver::ResolvedModule,
    cached_syntax: Option<Arc<crate::syntax::Module>>,
    skip_import_clauses: bool,
    options: CompileOptions,
    instrument: bool,
    source: Option<Arc<crate::value::RuntimeSource>>,
    identity: Option<crate::modules::ModuleIdentity>,
) -> Result<crate::modules::UnitId, RuntimeError> {
    // Raw development blocks may omit provenance, but their logical IDs
    // still share the same address space as compiler-created metadata.
    program.align_metadata()?;
    let blocks_start = program.blocks.next_id();
    let unit = replacement.unwrap_or(crate::modules::UnitId(
        program
            .units
            .next_id()
            .try_into()
            .map_err(|_| invalid("module unit limit"))?,
    ));
    let declaration_base = program.next_declaration;
    program.next_declaration = declaration_base
        .checked_add(resolved.module.source.len_bytes() + 2)
        .ok_or_else(|| invalid("declaration identity limit"))?;
    let (declared_recipes, module_recipes, this_recipes) = if replacement.is_some() {
        Compiler::seed_recipe_caches(program, unit)
    } else {
        (
            crate::heap::FastMap::default(),
            crate::heap::FastMap::default(),
            crate::heap::FastMap::default(),
        )
    };
    let type_lookup = build_type_lookup(resolved);
    let mut compiler = Compiler {
        resolved,
        type_lookup,
        program,
        unit,
        declaration_base,
        source,
        identity,
        options,
        member: PklString::default(),
        super_method_allowed: false,
        module_annotation: false,
        let_members: Vec::new(),
        type_scopes: Vec::new(),
        modifiers: Vec::new(),
        constraint_module: false,
        runtime_type_owner: resolved
            .module
            .declaration
            .as_ref()
            .is_some_and(|declaration| declaration.parent.is_some()),
        runtime_type_fallback: None,
        alias_frames: Vec::new(),
        constraint_origins: BTreeMap::new(),
        active_constraints: crate::heap::FastMap::default(),
        shared_constraint_roots: crate::heap::FastMap::default(),
        active_type_parameters: BTreeMap::new(),
        method_type_parameters: Vec::new(),
        constructor_parameters_bound: false,
        parameter_spans: BTreeMap::new(),
        parameter_label_spans: BTreeMap::new(),
        argument_spans: BTreeMap::new(),
        function_counts: crate::heap::FastMap::default(),
        entry_counts: crate::heap::FastMap::default(),
        function_names: crate::heap::FastMap::default(),
        declared_recipes,
        module_recipes,
        this_recipes,
        instrument,
        replaying_prefix_error: false,
        type_compile_depth: 0,
        type_compile_nodes: 0,
        zero_arg_alias_cache: crate::heap::FastMap::default(),
        precompiled_fallback_args: Vec::new(),
    };
    let module_name = resolved
        .module
        .declaration
        .as_ref()
        .and_then(|declaration| declaration.name.as_ref())
        .map(|parts| PklString::join(parts, "."))
        .unwrap_or_else(|| {
            compiler
                .source
                .as_ref()
                .map_or_else(PklString::default, |source| source.module_name.clone())
        });
    let is_base_module = compiler.identity.as_ref().is_some_and(|identity| {
        identity.original_uri == "pkl:base" || identity.resolved_uri == "pkl:base"
    });
    let is_primary_root = !is_base_module
        && (replacement == Some(crate::modules::UnitId(0))
            || (replacement.is_none() && compiler.program.module_template.is_none()));
    let template = compiler.object_template(&resolved.module.members, false, false)?;
    if is_primary_root {
        compiler.program.module_template = Some(template);
        compiler.program.module_name = module_name.clone();
    }
    let mut initial_module_members = Vec::new();
    // AstBuilder.doVisitModuleProperties installs declarations before ClassNode
    // executes module annotations, then publishes ordinary properties and methods.
    for kind in 0..3 {
        for (index, member) in resolved.module.members.iter().enumerate() {
            let declaration_kind = match member.expr.kind {
                crate::syntax::ExprKind::Import { .. } => Some(0),
                crate::syntax::ExprKind::Class { .. } => Some(1),
                crate::syntax::ExprKind::TypeAlias { .. } => Some(2),
                _ => None,
            };
            if declaration_kind == Some(kind) {
                initial_module_members.push(compiler.program.objects[template][index].clone());
            }
        }
    }
    let mode = match resolved
        .module
        .declaration
        .as_ref()
        .and_then(|declaration| declaration.parent.as_ref())
        .map(|parent| parent.kind)
    {
        Some(crate::syntax::ModuleParentKind::Extends) => modules::ModuleMode::Extends,
        Some(crate::syntax::ModuleParentKind::Amends) => modules::ModuleMode::Amends,
        None => modules::ModuleMode::Plain,
    };
    let modifiers = resolved
        .module
        .declaration
        .as_ref()
        .map_or(0, |declaration| {
            crate::syntax::modifier_flags(&declaration.modifiers)
        });
    let mut entry = Code::default();
    if is_primary_root {
        // Java initializes and eagerly forces the private base module before a
        // user module runs. Its output also initializes PcfRenderer's shared
        // method slots through an ordinary Module-valued renderDocument call.
        entry.push(Instruction::LoadBaseModule);
        entry.push(Instruction::Pop);
    }
    for warning in &resolved.module_type_warnings {
        entry.push(Instruction::EmitModuleWarning(Box::new(warning.clone())));
    }

    entry.push(Instruction::PrepareModuleImports(unit));
    entry.push(Instruction::MakeObject {
        template,
        has_parent: false,
    });
    if let Some(parent) = resolved
        .module
        .declaration
        .as_ref()
        .and_then(|declaration| declaration.parent.as_ref())
    {
        let spec = if resolved.preparation_is_evaluation {
            modules::ImportSpec::authored(parent.uri.clone(), parent.span, unit)
        } else {
            modules::ImportSpec::new(
                parent.uri.clone(),
                parent.span,
                unit,
                compiler.identity.as_ref(),
            )?
        };
        entry.push_at(Instruction::ImportModule(Box::new(spec)), parent.span);
        entry.push_at(Instruction::InitializeModuleParent, parent.span);
    }
    compiler
        .type_scopes
        .push(extract_type_scope(&resolved.module.members));
    if let Some(declaration) = &resolved.module.declaration {
        compiler.module_annotation = true;
        let annotations = compiler.annotations(&declaration.annotations, &mut entry);
        compiler.module_annotation = false;
        annotations?;
    }
    for method in [false, true] {
        if mode == modules::ModuleMode::Amends {
            break;
        }
        for (index, member) in resolved.module.members.iter().enumerate() {
            let compiled = compiler.program.objects[template][index].clone();
            if compiled.method != method {
                continue;
            }
            let annotated = mode != modules::ModuleMode::Amends
                && !member.annotations.is_empty()
                && !matches!(
                    member.expr.kind,
                    crate::syntax::ExprKind::Class { .. }
                        | crate::syntax::ExprKind::TypeAlias { .. }
                );
            if annotated {
                compiler.member_annotations(member, &mut entry, false)?;
            }
            compiler.initialize_member_types(std::slice::from_ref(member), true, &mut entry)?;
            if annotated {
                if method {
                    entry.push(Instruction::InitializeDeprecation);
                    entry.push(Instruction::StoreDeprecation);
                }
                entry.push(Instruction::PublishMemberAnnotations {
                    code: compiled.code,
                });
            }
            entry.push(Instruction::PublishModuleMember {
                code: compiled.code,
            });
        }
    }
    entry.push(Instruction::ReadModuleVersion);
    entry.push(Instruction::CheckModuleVersion);
    entry.push(Instruction::FinishModule);
    compiler.type_scopes.pop();
    entry.push(Instruction::Return);
    let entry = compiler.block(entry, None)?;
    if is_primary_root {
        compiler.program.entry = entry;
        compiler.program.initial_module_members = initial_module_members.clone();
    }
    compiler
        .program
        .constraint_origins
        .extend(compiler.constraint_origins);
    let built_unit = modules::ModuleUnit {
        id: unit,
        identity: compiler.identity,
        standard_library: false,
        singleton_cache_key: None,
        key: None,
        delegate_key: None,
        build: None,
        syntax: Some(cached_syntax.unwrap_or_else(|| Arc::clone(&resolved.module))),
        source: compiler.source,
        name: module_name,
        template,
        entry,
        blocks_start,
        initial_members: initial_module_members,
        import_order: uri_resolution::module_import_order_filtered(resolved, skip_import_clauses),
        mode,
        modifiers,
        class_id: if is_primary_root {
            reference::MODULE_ID
        } else {
            declaration_base + resolved.module.source.len_bytes() + 1
        },
    };
    if let Some(id) = replacement {
        compiler.program.units[id.0 as usize] = built_unit;
    } else {
        compiler.program.units.try_push(built_unit)?;
    }
    Ok(unit)
}

#[derive(Default)]
struct Code {
    instructions: Vec<Instruction>,
    spans: Vec<Option<Span>>,
    inferred_entry_parent_spans: Vec<(Span, Span, bool)>,
    let_scopes: Vec<LetScope>,
    amendment_parent_scopes: Vec<AmendmentParentScope>,
    type_casts: Vec<usize>,
    method_arities: BTreeMap<usize, usize>,
    call_comparison_lhs: BTreeMap<usize, PklString>,
}
impl Code {
    /// Instrumentation observes a literal without changing its ConstantNode
    /// allocation. Box that declaration result once, not once per receiver.
    fn box_constant_result(&mut self) -> bool {
        let mut body = self
            .instructions
            .iter_mut()
            .filter(|instruction| !matches!(instruction, Instruction::Observe(_)));
        let (Some(Instruction::Constant(value)), None) = (body.next(), body.next()) else {
            return false;
        };
        *value = value.clone().boxed();
        true
    }
    fn push(&mut self, instruction: Instruction) {
        self.instructions.push(instruction);
        self.spans.push(None);
    }
    fn push_at(&mut self, instruction: Instruction, span: Span) {
        self.instructions.push(instruction);
        self.spans.push(Some(span));
    }
}
impl std::ops::Deref for Code {
    type Target = [Instruction];
    fn deref(&self) -> &Self::Target {
        &self.instructions
    }
}
impl std::ops::DerefMut for Code {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.instructions
    }
}

#[derive(Clone)]
struct TypeScopeClass {
    name: PklString,
    expr_span: Span,
    local: bool,
    abstract_: bool,
}

fn extract_type_scope(members: &[crate::syntax::Member]) -> Vec<TypeScopeClass> {
    let mut out = Vec::new();
    for m in members {
        if matches!(m.expr.kind, crate::syntax::ExprKind::Class { .. }) {
            let flags = crate::syntax::modifier_flags(&m.modifiers);
            out.push(TypeScopeClass {
                name: m.name.clone(),
                expr_span: m.expr.span,
                local: flags & crate::syntax::ModifierKind::Local.flag() != 0,
                abstract_: flags & crate::syntax::ModifierKind::Abstract.flag() != 0,
            });
        }
    }
    out
}

fn build_type_lookup<'a>(
    resolved: &'a crate::resolver::ResolvedModule,
) -> crate::heap::FastMap<&'a PklString, &'a crate::syntax::Member> {
    let mut type_lookup: crate::heap::FastMap<&'a PklString, &'a crate::syntax::Member> =
        crate::heap::FastMap::default();
    type_lookup.reserve(resolved.module.members.len());
    for member in &resolved.module.members {
        if !matches!(
            member.expr.kind,
            crate::syntax::ExprKind::Function { method: true, .. }
        ) {
            type_lookup.entry(&member.name).or_insert(member);
        }
    }
    type_lookup
}

struct Compiler<'a> {
    resolved: &'a crate::resolver::ResolvedModule,
    type_lookup: crate::heap::FastMap<&'a PklString, &'a crate::syntax::Member>,
    program: &'a mut Program,
    unit: crate::modules::UnitId,
    declaration_base: usize,
    source: Option<Arc<crate::value::RuntimeSource>>,
    identity: Option<crate::modules::ModuleIdentity>,
    options: CompileOptions,
    member: PklString,
    /// Whether the current member has a class or non-amend module scope.
    super_method_allowed: bool,
    module_annotation: bool,
    let_members: Vec<PklString>,
    type_scopes: Vec<Vec<TypeScopeClass>>,
    modifiers: Vec<crate::syntax::Modifier>,
    constraint_module: bool,
    runtime_type_owner: bool,
    runtime_type_fallback: Option<Span>,
    /// Alias use sites retained separately from executable constraint blocks.
    alias_frames: Vec<RuntimeFrame>,
    constraint_origins: BTreeMap<usize, (Vec<RuntimeFrame>, Vec<RuntimeFrame>)>,
    /// Constraint bytecode is a graph: a recursive type use can point back to
    /// a reserved block without recursively compiling that expression again.
    active_constraints: crate::heap::FastMap<Span, usize>,
    /// Local-writing constraints retain their declaration call target across substitutions.
    shared_constraint_roots: crate::heap::FastMap<Span, usize>,
    active_type_parameters: BTreeMap<PklString, TypeCheck>,
    method_type_parameters: Vec<BTreeMap<PklString, (usize, usize)>>,
    /// Alias cloning visits inline/lambda nodes, but not lazy member call targets.
    constructor_parameters_bound: bool,
    parameter_spans: BTreeMap<PklString, Span>,
    /// Union labels retain the actual type node rather than its failing child.
    parameter_label_spans: BTreeMap<PklString, Span>,
    /// Constructor parent nodes retain the authored actual, including alias syntax.
    argument_spans: BTreeMap<PklString, Span>,
    function_counts: crate::heap::FastMap<PklString, usize>,
    entry_counts: crate::heap::FastMap<PklString, usize>,
    function_names: crate::heap::FastMap<Span, PklString>,
    declared_recipes: crate::heap::FastMap<Span, usize>,
    module_recipes: crate::heap::FastMap<Span, usize>,
    this_recipes: crate::heap::FastMap<Span, usize>,
    instrument: bool,
    replaying_prefix_error: bool,
    type_compile_depth: usize,
    type_compile_nodes: usize,
    zero_arg_alias_cache: crate::heap::FastMap<Span, (TypeCheck, usize)>,
    precompiled_fallback_args: Vec<(Span, TypeCheck)>,
}

const MAX_TYPE_COMPILE_DEPTH: usize = 128;
const MAX_TYPE_COMPILE_NODES: usize = 65_536;

fn type_has_constraints(ty: &TypeCheck) -> bool {
    let mut stack = vec![ty];
    let mut visited = crate::heap::FastMap::default();
    while let Some(mut cur) = stack.pop() {
        let mut already_seen = false;
        while let TypeCheck::Shared(shared) = cur {
            if visited.insert(shared.as_ptr_id(), ()).is_some() {
                already_seen = true;
                break;
            }
            cur = shared.inner();
        }
        if already_seen {
            continue;
        }
        match cur {
            TypeCheck::Constrained { .. } => return true,
            TypeCheck::Nullable(inner)
            | TypeCheck::Alias(inner)
            | TypeCheck::GenericAlias(inner)
            | TypeCheck::ClassType(inner)
            | TypeCheck::VarArgs { element: inner, .. } => stack.push(inner),
            TypeCheck::NamedAlias {
                arguments,
                expanded,
                ..
            } => {
                stack.extend(arguments.iter());
                stack.push(expanded);
            }
            TypeCheck::Union { types, .. } => stack.extend(types.iter()),
            TypeCheck::Function {
                parameters, result, ..
            } => {
                if let Some(params) = parameters {
                    stack.extend(params.iter());
                }
                stack.push(result);
            }
            TypeCheck::Reference { domain, referent } => {
                stack.push(domain);
                stack.push(referent);
            }
            TypeCheck::ParameterizedCollection { arguments, .. }
            | TypeCheck::Pair { arguments }
            | TypeCheck::CollectionBase { arguments } => {
                stack.extend(arguments.iter().map(|(t, _)| t));
            }
            TypeCheck::Declared { arguments, .. } => stack.extend(arguments.iter()),
            _ => {}
        }
    }
    false
}

fn authored_type_constraints(ty: &crate::syntax::Type) -> bool {
    use crate::syntax::TypeKind;
    match &ty.kind {
        TypeKind::Constrained { .. } => true,
        TypeKind::Named { arguments, .. } => arguments.iter().any(authored_type_constraints),
        TypeKind::Nullable(inner) => authored_type_constraints(inner),
        TypeKind::Union { types, .. } => types.iter().any(authored_type_constraints),
        TypeKind::Function {
            parameters,
            return_type,
        } => {
            parameters.iter().any(authored_type_constraints)
                || authored_type_constraints(return_type)
        }
        _ => false,
    }
}

// Only an authored `as`/`is` expression supplies the current member as the
// trailing Reference-use frame. Declaration annotations keep their own owner.
#[derive(Clone, Copy)]
enum ReferenceUseSite {
    Declaration,
    ExpressionCastOrTest,
}

fn append_member_name(
    previous: &PklString,
    name: &PklString,
    module_annotation: bool,
) -> PklString {
    let sep = if previous.is_empty() {
        if module_annotation { '.' } else { '#' }
    } else {
        '.'
    };
    if let (Some(prev_s), Some(name_s)) = (previous.as_str(), name.as_str()) {
        let regular = crate::parser::is_regular_identifier(name_s);
        let mut out =
            String::with_capacity(prev_s.len() + 1 + name_s.len() + if regular { 0 } else { 2 });
        out.push_str(prev_s);
        out.push(sep);
        if !regular {
            out.push('`');
            out.push_str(name_s);
            out.push('`');
        } else {
            out.push_str(name_s);
        }
        return PklString::from(out);
    }
    let label = crate::diagnostic_names::quote_identifier(name.clone());
    if previous.is_empty() {
        PklString::from(if module_annotation { "." } else { "#" }).concat(&label)
    } else {
        previous.concat(&".".into()).concat(&label)
    }
}

impl<'a> Compiler<'a> {
    /// Source owned by the executable value after Java's grouping removal and
    /// direct numeric negation folding. Authored spans remain the identity for
    /// resolution and assertion observations; runtime value locations use this.
    fn executable_value_span(&self, expression: &crate::syntax::Expr) -> Span {
        use crate::syntax::{ExprKind, UnaryOp};

        let expression = expression.unparenthesized();
        if let Some(span) = self
            .resolved
            .module
            .folded_integer_spans
            .get(&expression.span)
        {
            return *span;
        }
        if let ExprKind::Unary {
            op: UnaryOp::Negate,
            operand,
        } = &expression.kind
            && matches!(operand.kind, ExprKind::Float(_))
        {
            return operand.span;
        }
        expression.span
    }

    /// Constant members have no Java MemberNode. Their inserted value frame
    /// comes from ObjectMember.getBodySection's authored header suffix instead.
    fn constant_member_body(&self, expression: &crate::syntax::Expr) -> bool {
        use crate::resolver::Binding;
        use crate::syntax::{ExprKind, UnaryOp};

        match &expression.unparenthesized().kind {
            ExprKind::Null
            | ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::String(_) => return true,
            ExprKind::Unary {
                op: UnaryOp::Negate,
                operand,
            } if matches!(operand.kind, ExprKind::Float(_)) => return true,
            ExprKind::Call {
                callee,
                type_arguments,
                arguments,
            } if type_arguments.is_empty()
                && matches!(
                    &callee.kind,
                    ExprKind::Name(name) if matches!(name.as_str(), Some("List" | "Set" | "Map"))
                )
                && self.resolved.names.get(&callee.span) == Some(&Binding::ImplicitMethod) =>
            {
                if arguments.is_empty() {
                    return true;
                }
            }
            _ => return false,
        }
        let mut pending = vec![expression];
        while let Some(expression) = pending.pop() {
            match &expression.unparenthesized().kind {
                ExprKind::Null
                | ExprKind::Bool(_)
                | ExprKind::Int(_)
                | ExprKind::Float(_)
                | ExprKind::String(_) => {}
                ExprKind::Unary {
                    op: UnaryOp::Negate,
                    operand,
                } if matches!(operand.kind, ExprKind::Float(_)) => {}
                ExprKind::Call {
                    callee,
                    type_arguments,
                    arguments,
                } if type_arguments.is_empty()
                    && matches!(
                        &callee.kind,
                        ExprKind::Name(name) if matches!(name.as_str(), Some("List" | "Set" | "Map"))
                    )
                    && self.resolved.names.get(&callee.span) == Some(&Binding::ImplicitMethod) =>
                {
                    pending.extend(arguments);
                }
                _ => return false,
            }
        }
        true
    }

    fn constant_member_value_span(
        &self,
        expression: &crate::syntax::Expr,
        header_end: usize,
        entry: bool,
    ) -> Span {
        let suffix = self
            .resolved
            .module
            .source
            .entire()
            .range(header_end..expression.span.end);
        if suffix.is_empty() {
            return expression.span;
        }
        let skip = suffix
            .characters()
            .take_while(|(_, ch)| {
                ch.scalar().is_some_and(|ch| {
                    (entry && ch == ']') || ch == '=' || crate::diagnostic::java_whitespace(ch)
                })
            })
            .map(|(_, ch)| ch.len_bytes())
            .sum::<usize>();
        Span::new(header_end + skip, expression.span.end)
    }

    fn property_value_span_with_const(
        &self,
        member: &crate::syntax::Member,
        is_constant: bool,
    ) -> Span {
        if matches!(member.expr.kind, crate::syntax::ExprKind::Uninitialized) {
            return member.name_span;
        }
        // VmUtils.createObjectProperty retains a member node for local typed
        // properties even when the body is constant, so their lowered body owns
        // the frame. This distinction applies to module, class and object scopes.
        if is_constant {
            let header_end = member
                .ty
                .as_ref()
                .map_or(member.name_span.end, |ty| ty.span.end);
            self.constant_member_value_span(&member.expr, header_end, false)
        } else {
            self.executable_value_span(&member.expr)
        }
    }

    fn property_value_span(&self, member: &crate::syntax::Member) -> Span {
        let is_constant =
            !(member.local && member.ty.is_some()) && self.constant_member_body(&member.expr);
        self.property_value_span_with_const(member, is_constant)
    }

    fn object(&mut self, members: &[crate::syntax::Member]) -> Result<usize, RuntimeError> {
        self.object_template(members, false, true)
    }

    fn object_template(
        &mut self,
        members: &[crate::syntax::Member],
        class: bool,
        object_body: bool,
    ) -> Result<usize, RuntimeError> {
        self.type_scopes.push(extract_type_scope(members));
        let mut result = Vec::with_capacity(members.len());
        let object_method = object_body
            || (!class
                && self
                    .resolved
                    .module
                    .declaration
                    .as_ref()
                    .and_then(|declaration| declaration.parent.as_ref())
                    .is_some_and(|parent| parent.kind == crate::syntax::ModuleParentKind::Amends));
        for member in members {
            let scope_count = self.type_scopes.len();
            let saved_class_state = class.then(|| (self.member.clone(), self.modifiers.clone()));
            match self.object_member(member, object_method) {
                Ok(compiled) => {
                    self.program.metadata[compiled.code].inline_property_typecheck =
                        object_body && member.local;
                    result.push(compiled);
                }
                Err(error) if class => {
                    let (previous_member, previous_modifiers) =
                        saved_class_state.expect("saved state for class template");
                    // A later declaration's unresolved type must not outrun an earlier
                    // declaration's override error. Replay failures during class
                    // initialization, without running any property initializer.
                    self.type_scopes.truncate(scope_count);
                    self.member = append_member_name(&previous_member, &member.name, false);
                    let mut code = Code::default();
                    code.push_at(
                        Instruction::Fail(Box::new(error.clone())),
                        error.span.unwrap_or(member.span),
                    );
                    let block = self.block(code, Some(member.name_span))?;
                    self.program.metadata[block].initialization_error = Some(error);
                    self.program
                        .declaration_sources
                        .insert(block, member.declaration_source());
                    result.push(Member {
                        flags: Member::declaration_flags(member),
                        entry: false,
                        name: member.name.clone(),
                        code: block,
                        local: member.local,
                        method: matches!(
                            member.expr.kind,
                            crate::syntax::ExprKind::Function { method: true, .. }
                        ),
                        ty: None,
                        type_span: None,
                        constant: false,
                        fixed: false,
                    });
                    self.member = previous_member;
                    self.modifiers = previous_modifiers;
                }
                Err(error) => return Err(error),
            }
        }
        let index = self.program.objects.try_push(result)?;
        self.type_scopes.pop();
        Ok(index)
    }

    fn object_member(
        &mut self,
        member: &crate::syntax::Member,
        object_method: bool,
    ) -> Result<Member, RuntimeError> {
        let previous = std::mem::replace(&mut self.constructor_parameters_bound, false);
        let previous_super_method_allowed =
            std::mem::replace(&mut self.super_method_allowed, !object_method);
        let result = self.object_member_body(member, object_method);
        if let Ok(compiled) = &result {
            self.program
                .declaration_sources
                .insert(compiled.code, member.declaration_source());
        }
        self.super_method_allowed = previous_super_method_allowed;
        self.constructor_parameters_bound = previous;
        result
    }

    fn object_member_body(
        &mut self,
        member: &crate::syntax::Member,
        object_method: bool,
    ) -> Result<Member, RuntimeError> {
        let previous_modifiers = if member.modifiers.is_empty() {
            std::mem::take(&mut self.modifiers)
        } else {
            std::mem::replace(&mut self.modifiers, member.modifiers.clone())
        };
        self.validate_modifiers(member)?;
        let previous_member = self.member.clone();
        self.member = append_member_name(&previous_member, &member.name, self.module_annotation);
        let mut initialization_error = None;
        let compiled_type = member.ty.as_ref().map(|ty| {
            self.compile_type(ty).unwrap_or_else(|error| {
                initialization_error = Some(error);
                TypeCheck::Unknown
            })
        });
        if initialization_error.is_none()
            && let crate::syntax::ExprKind::Function {
                type_parameters,
                parameters,
                return_type,
                method: true,
                ..
            } = &member.expr.kind
        {
            let pushed = !type_parameters.is_empty();
            if pushed {
                let scope = type_parameters
                    .iter()
                    .enumerate()
                    .map(|(index, tp)| (tp.name.clone(), (usize::MAX, index)))
                    .collect();
                self.method_type_parameters.push(scope);
            }
            for ty in parameters
                .iter()
                .filter_map(|p| p.ty.as_ref())
                .chain(return_type.iter())
            {
                if let Err(error) = self.compile_type(ty) {
                    initialization_error = Some(error);
                    break;
                }
            }
            if pushed {
                self.method_type_parameters.pop();
            }
        }
        let mut instructions = Code::default();
        if object_method
            && matches!(
                member.expr.kind,
                crate::syntax::ExprKind::Function { method: true, .. }
            )
        {
            // ObjectMethodNode resolves its signature when the lazy member's
            // call target is requested, not when its enclosing object is built.
            instructions.push(Instruction::BeginObjectMethodSignature);
            self.initialize_member_types(std::slice::from_ref(member), true, &mut instructions)?;
            instructions.push(Instruction::EndObjectMethodSignature);
        }
        if let Some(error) = &initialization_error {
            // Annotation resolution runs when the owner is initialized. Keep a
            // stub body so compilation cannot bypass earlier type dependencies.
            instructions.push_at(
                Instruction::Fail(Box::new(error.clone())),
                error.span.unwrap_or(member.span),
            );
        } else if matches!(member.expr.kind, crate::syntax::ExprKind::Uninitialized) {
            if self
                .source
                .as_ref()
                .is_some_and(|source| source.uri == "pkl:reflect")
                && let Some(operation) = reflection::Operation::binding(&self.member)
            {
                instructions.push_at(Instruction::ReflectCall(operation), member.name_span);
            } else if self.resolved.standard_library
                && self
                    .source
                    .as_ref()
                    .is_some_and(|source| source.uri == "pkl:net")
                && let Some(operation) = net::Operation::property_binding(&self.member)
            {
                instructions.push_at(Instruction::NetCall(operation), member.name_span);
            } else if self.resolved.standard_library
                && self.source.as_ref().is_some_and(|source| {
                    matches!(source.uri.as_str(), Some("pkl:platform" | "pkl:release"))
                })
                && self.member == "#current"
                && self
                    .modifiers
                    .iter()
                    .any(|modifier| modifier.kind == crate::syntax::ModifierKind::External)
            {
                if self.source.as_ref().unwrap().uri == "pkl:platform" {
                    instructions.push_at(Instruction::PlatformCurrent, member.name_span);
                } else {
                    instructions.push_at(Instruction::ReleaseCurrent, member.name_span);
                }
            } else {
                self.default_property(member, &mut instructions)?;
            }
        } else if matches!(member.expr.kind, crate::syntax::ExprKind::TypeAlias { .. }) {
            self.type_alias_expression(&member.expr, &mut instructions)?;
        } else if matches!(member.expr.kind, crate::syntax::ExprKind::Class { .. }) {
            self.class_declaration_expression(&member.expr, &mut instructions)?;
        } else {
            if member.local
                && let Some(ty) = &member.ty
            {
                self.initialize_type_resolution(ty, &mut instructions);
            }
            self.expression_with_property_parent(&member.expr, &mut instructions, Some(member))?;
        }
        let is_constant_body =
            !(member.local && member.ty.is_some()) && self.constant_member_body(&member.expr);
        let constant_member = is_constant_body && instructions.box_constant_result();
        let property_typecheck = member.ty.as_ref().map(|_| instructions.len());
        if let Some(ty) = &member.ty {
            instructions.push_at(
                Instruction::CheckType(Box::new(compiled_type.clone().expect("member annotation"))),
                self.type_source_span(ty),
            );
        }
        instructions.push(Instruction::Return);
        let code = self.program.blocks.next_id();
        let header_span = Span::new(
            member.span.start,
            member
                .ty
                .as_ref()
                .map_or(member.name_span.end, |ty| ty.span.end),
        );
        self.block(instructions, Some(header_span))?;
        let mod_flags = crate::syntax::modifier_flags(&member.modifiers);
        let meta = &mut self.program.metadata[code];
        meta.hidden = mod_flags & crate::syntax::ModifierKind::Hidden.flag() != 0;
        meta.constant_member = constant_member;
        meta.constant_body = is_constant_body;
        meta.member_span = Some(member.span);
        meta.initialization_error = initialization_error;
        meta.property_typecheck = property_typecheck;
        meta.amendment = member.is_amendment();
        meta.amendment_parent_span = member.is_amendment().then_some(member.name_span);
        meta.fixed_span = member.override_fixed_span;
        meta.const_span = member.override_const_span;
        let value_span = self.property_value_span_with_const(member, is_constant_body);
        self.program.metadata[code].value_span = (!matches!(
            member.expr.unparenthesized().kind,
            crate::syntax::ExprKind::Module
        ))
        .then_some(value_span);
        if let crate::syntax::ExprKind::Function {
            parameters,
            method: true,
            ..
        } = &member.expr.kind
        {
            self.program.metadata[code].method_signature = Some((
                member
                    .name
                    .concat(&"(".into())
                    .concat(&PklString::join(
                        &parameters
                            .iter()
                            .map(|p| p.name.clone())
                            .collect::<Vec<_>>(),
                        ", ",
                    ))
                    .concat(&")".into()),
                parameters.len(),
            ));
        }
        self.member = previous_member;
        self.modifiers = previous_modifiers;
        Ok(Member {
            flags: Member::declaration_flags(member),
            entry: false,
            name: member.name.clone(),
            code,
            local: mod_flags & crate::syntax::ModifierKind::Local.flag() != 0,
            ty: compiled_type,
            type_span: member.ty.as_ref().map(|ty| self.type_source_span(ty)),
            fixed: mod_flags & crate::syntax::ModifierKind::Fixed.flag() != 0,
            constant: mod_flags & crate::syntax::ModifierKind::Const.flag() != 0
                || matches!(
                    member.expr.kind,
                    crate::syntax::ExprKind::Class { .. }
                        | crate::syntax::ExprKind::TypeAlias { .. }
                ),
            method: matches!(
                member.expr.kind,
                crate::syntax::ExprKind::Function { method: true, .. }
            ),
        })
    }

    fn block(&mut self, code: Code, declaration: Option<Span>) -> Result<usize, RuntimeError> {
        self.program.alloc_block(
            code.instructions,
            BlockMetadata {
                unit: Some(self.unit),
                module_receiver_input: None,
                source: self.source.clone(),
                hidden: false,
                anonymous_root: false,
                stdlib_bootstrap: false,
                constant_member: false,
                constant_body: false,
                spans: code.spans,
                member: self.member.clone(),
                declaration,
                member_span: None,
                value_span: None,
                property_typecheck: None,
                inline_property_typecheck: false,
                amendment: false,
                amendment_parent_span: None,
                inferred_entry_parent_spans: code.inferred_entry_parent_spans,
                fixed_span: None,
                const_span: None,
                initialization_error: None,
                method_signature: None,
                method_arities: code.method_arities,
                call_comparison_lhs: code.call_comparison_lhs,
                type_parameter_count: 0,
                method_parameter_types: Vec::new(),
                method_parameter_sources: Vec::new(),
                let_scopes: code.let_scopes,
                amendment_parent_scopes: code.amendment_parent_scopes,
                constraint_root: None,
                inline_constraint: false,
                type_casts: code.type_casts,
            },
        )
    }

    fn finish_reserved_block(&mut self, block: usize, code: Code) {
        self.program.blocks[block] = code.instructions;
        let metadata = &mut self.program.metadata[block];
        metadata.spans = code.spans;
        metadata.inferred_entry_parent_spans = code.inferred_entry_parent_spans;
        metadata.method_arities = code.method_arities;
        metadata.call_comparison_lhs = code.call_comparison_lhs;
        metadata.let_scopes = code.let_scopes;
        metadata.amendment_parent_scopes = code.amendment_parent_scopes;
        metadata.type_casts = code.type_casts;
    }

    // Alias annotations compile nested object bodies. Keep this path out of
    // inner_expression's large general-dispatch frame during stdlib bootstrap.
    fn type_alias_expression(
        &mut self,
        expression: &crate::syntax::Expr,
        output: &mut Code,
    ) -> Result<(), RuntimeError> {
        let crate::syntax::ExprKind::TypeAlias {
            type_parameters,
            ty,
            ..
        } = &expression.kind
        else {
            return Err(invalid("type alias expression"));
        };
        let begin = output.len();
        let declaration_name = self
            .resolved
            .module
            .members
            .iter()
            .find(|member| member.expr.span == expression.span)
            .map(|member| {
                PklString::from("#").concat(
                    &self
                        .resolved
                        .module
                        .source
                        .slice(member.name_span)
                        .expect("declaration source span")
                        .to_pkl_string(),
                )
            })
            .unwrap_or_else(|| self.member.clone());
        let canonical_base_mixin = self
            .source
            .as_ref()
            .is_some_and(|source| source.uri == "pkl:base")
            && declaration_name == "#Mixin";
        output.push(Instruction::BeginTypeAlias {
            declaration: self.declaration_base + expression.span.start,
            name: Box::new(declaration_name),
            end: 0,
        });
        self.declaration_annotations(expression, output)?;
        let declaration = self.declaration_base + expression.span.start;
        let formals = type_parameters
            .iter()
            .map(|parameter| {
                (
                    parameter.name.clone(),
                    TypeCheck::Parameter {
                        block: declaration,
                        name: parameter.name.clone(),
                    },
                )
            })
            .collect();
        let previous_module = std::mem::replace(&mut self.constraint_module, true);
        let alias_body =
            self.compile_type_at(ty, self.type_scopes.len(), &mut BTreeSet::new(), &formals);
        self.constraint_module = previous_module;
        if let Ok(body) = alias_body {
            if canonical_base_mixin {
                self.program.base_mixin_declaration = Some(declaration);
            }
            self.program.alias_definitions.insert(
                declaration,
                type_resolution::AliasDefinition {
                    parameters: type_parameters
                        .iter()
                        .map(|parameter| parameter.name.clone())
                        .collect(),
                    body,
                    origin: RuntimeFrame {
                        anonymous: false,
                        source: self.source.clone(),
                        span: ty.span,
                        member: self.member.clone(),
                    },
                },
            );
        }
        let parameters = type_parameters
            .iter()
            .map(|parameter| (parameter.name.clone(), TypeCheck::Unknown))
            .collect();
        match self.compile_type_at(
            ty,
            self.type_scopes.len(),
            &mut BTreeSet::new(),
            &parameters,
        ) {
            Ok(_) => self.initialize_type_resolution_with_parameters(
                ty,
                &parameters,
                output,
                ReferenceUseSite::Declaration,
            ),
            Err(error) => {
                self.initialize_type_resolution_with_parameters(
                    ty,
                    &parameters,
                    output,
                    ReferenceUseSite::Declaration,
                );
                let span = error.span.unwrap_or(ty.span);
                output.push_at(Instruction::Fail(Box::new(error)), span);
            }
        }
        output.push(Instruction::FinishTypeAlias);
        let end = output.len();
        if let Instruction::BeginTypeAlias { end: target, .. } = &mut output[begin] {
            *target = end;
        }
        Ok(())
    }

    // Class member compilation can reenter the expression compiler.
    // Keep this path out of inner_expression's large general-dispatch frame.
    fn class_declaration_expression(
        &mut self,
        expression: &crate::syntax::Expr,
        output: &mut Code,
    ) -> Result<(), RuntimeError> {
        let crate::syntax::ExprKind::Class {
            type_parameters,
            superclass,
            members,
            header_span,
        } = &expression.kind
        else {
            return Err(invalid("class expression"));
        };
        if !type_parameters.is_empty() {
            return Err(unsupported_type("generic classes"));
        }
        let class = Class {
            module: self
                .source
                .as_ref()
                .map(|source| source.module_name.clone()),
            origin_uri: self
                .identity
                .as_ref()
                .map(|identity| identity.original_uri.clone())
                .or_else(|| self.source.as_ref().map(|source| source.uri.clone())),
            id: self.declaration_base + expression.span.start,
            // PClassInfo receives the raw declaration name; quoted
            // SymbolTable scope labels belong only to diagnostics.
            name: self
                .type_scopes
                .iter()
                .rev()
                .flatten()
                .find(|member| member.expr_span == expression.span)
                .map(|member| member.name.clone())
                .ok_or_else(|| invalid("missing class declaration name"))?,
            open: crate::syntax::modifier_flags(&self.modifiers)
                & crate::syntax::ModifierKind::Open.flag()
                != 0,
            abstract_: crate::syntax::modifier_flags(&self.modifiers)
                & crate::syntax::ModifierKind::Abstract.flag()
                != 0,
        };
        let is_local = crate::syntax::modifier_flags(&self.modifiers)
            & crate::syntax::ModifierKind::Local.flag()
            != 0;
        self.program
            .class_declarations
            .insert(class.id, (self.unit, class.name.clone(), is_local));
        // Class definitions are forced lazily, including their member type resolution.
        let arena = modules::ArenaCheckpoint::new(self.program);
        let checkpoint = (
            self.type_scopes.len(),
            self.member.clone(),
            self.modifiers.clone(),
        );
        let template = match self.object_template(members, true, false) {
            Ok(template) => template,
            Err(error) => {
                arena.rollback(self.program);
                self.type_scopes.truncate(checkpoint.0);
                self.member = checkpoint.1;
                self.modifiers = checkpoint.2;
                let span = error.span.unwrap_or(expression.span);
                output.push_at(Instruction::Fail(Box::new(error.at(span))), span);
                return Ok(());
            }
        };
        let begin = output.len();
        output.push_at(
            Instruction::BeginClass {
                template,
                class: Box::new(class),
                header_span: *header_span,
                end: 0,
            },
            expression.span,
        );
        if let Some(parent) = superclass {
            if let Err(error) =
                self.class_expression(parent, output, self.type_scopes.len(), &mut BTreeSet::new())
            {
                output.push_at(
                    Instruction::Fail(Box::new(error.at(parent.span))),
                    parent.span,
                );
            } else {
                output.push_at(Instruction::SetClassParent, parent.span);
            }
        } else {
            output.push(Instruction::SetDefaultClassParent);
        }
        self.declaration_annotations(expression, output)?;
        self.type_scopes.push(extract_type_scope(members));
        // ClassNode initializes properties in declaration order, then methods.
        let compiled = self.program.objects[template].clone();
        for method in [false, true] {
            for (index, (member, compiled)) in members.iter().zip(&compiled).enumerate() {
                if compiled.method != method {
                    continue;
                }
                let annotated = !member.annotations.is_empty();
                if annotated {
                    self.member_annotations(member, output, true)?;
                }
                if let Some(error) = self.program.metadata[compiled.code]
                    .initialization_error
                    .clone()
                {
                    // Expansion failures still resolve declaration identities at
                    // runtime, including a previously published partial alias.
                    if let Some(ty) = &member.ty {
                        self.initialize_type_resolution(ty, output);
                    }
                    if let crate::syntax::ExprKind::Function {
                        type_parameters,
                        parameters,
                        return_type,
                        ..
                    } = &member.expr.kind
                    {
                        let pushed = !type_parameters.is_empty();
                        if pushed {
                            let scope = type_parameters
                                .iter()
                                .enumerate()
                                .map(|(index, tp)| (tp.name.clone(), (usize::MAX, index)))
                                .collect();
                            self.method_type_parameters.push(scope);
                        }
                        for ty in parameters
                            .iter()
                            .filter_map(|p| p.ty.as_ref())
                            .chain(return_type.iter())
                        {
                            self.initialize_type_resolution(ty, output);
                        }
                        if pushed {
                            self.method_type_parameters.pop();
                        }
                    }
                    output.push_at(
                        Instruction::Fail(Box::new(error.clone())),
                        error.span.unwrap_or(member.span),
                    );
                    continue;
                }
                self.initialize_member_types(std::slice::from_ref(member), true, output)?;
                if annotated && method {
                    output.push(Instruction::InitializeDeprecation);
                    output.push(Instruction::StoreDeprecation);
                }
                output.push_at(
                    if annotated {
                        Instruction::PublishAnnotatedClassMember { template, index }
                    } else {
                        Instruction::PublishClassMember { template, index }
                    },
                    member.name_span,
                );
            }
        }
        self.type_scopes.pop();
        output.push_at(Instruction::FinishClass, *header_span);
        let end = output.len();
        if let Instruction::BeginClass { end: target, .. } = &mut output[begin] {
            *target = end;
        }
        Ok(())
    }

    fn inner_expression(
        &mut self,
        expression: &crate::syntax::Expr,
        output: &mut Code,
    ) -> Result<(), RuntimeError> {
        use crate::resolver::Binding;
        use crate::syntax::ExprKind;
        match &expression.kind {
            ExprKind::Import {
                uri,
                uri_span,
                glob,
                ..
            } => {
                if *glob && uri.starts_with("...") && !self.resolved.preparation_is_evaluation {
                    return Err(RuntimeError::new(
                        ErrorKind::Type,
                        "Cannot combine glob imports with triple-dot module URIs.",
                    )
                    .at(expression.span));
                }
                let spec = if self.resolved.preparation_is_evaluation {
                    modules::ImportSpec::authored(uri.clone(), *uri_span, self.unit)
                } else {
                    modules::ImportSpec::new(
                        uri.clone(),
                        *uri_span,
                        self.unit,
                        self.identity.as_ref(),
                    )?
                };
                if *glob {
                    let spec = self.glob_spec(expression, Some(spec))?;
                    output.push_at(Instruction::ImportGlob(Box::new(spec)), expression.span);
                } else {
                    output.push_at(Instruction::ImportModule(Box::new(spec)), expression.span);
                }
            }
            ExprKind::Class { .. } => self.class_declaration_expression(expression, output)?,
            ExprKind::TypeAlias { .. } => self.type_alias_expression(expression, output)?,
            ExprKind::EntryParent => {
                output.push(Instruction::EntryParent {
                    end: output.len() + 3,
                });
                output.push(Instruction::EntryKey);
                output.push(Instruction::ApplyEntryDefault);
            }
            ExprKind::Uninitialized => {
                if self.resolved.standard_library
                    && self
                        .source
                        .as_ref()
                        .is_some_and(|source| source.uri == "pkl:analyze")
                    && self.member == "#importGraph"
                    && self
                        .modifiers
                        .iter()
                        .any(|modifier| modifier.kind == crate::syntax::ModifierKind::External)
                {
                    output.push(Instruction::AnalyzeImportGraph);
                } else if self.resolved.standard_library
                    && self
                        .source
                        .as_ref()
                        .is_some_and(|source| source.uri == "pkl:EvaluatorSettings")
                    && self.member == "#resolvePath"
                    && self
                        .modifiers
                        .iter()
                        .any(|modifier| modifier.kind == crate::syntax::ModifierKind::External)
                {
                    output.push(Instruction::ResolveEvaluatorSettingsPath);
                } else if self.resolved.standard_library
                    && self
                        .source
                        .as_ref()
                        .is_some_and(|source| source.uri == "pkl:EvaluatorSettings")
                    && self.member == "#Http.netRcHeaders"
                    && self
                        .modifiers
                        .iter()
                        .any(|modifier| modifier.kind == crate::syntax::ModifierKind::External)
                {
                    let base = output.len();
                    output.push(Instruction::LoadLocal(0));
                    output.push(Instruction::LoadLocal(0));
                    output.push(Instruction::TestType(Box::new(TypeCheck::String)));
                    output.push(Instruction::Not);
                    output.push(Instruction::JumpIfFalse(base + 6));
                    output.push(Instruction::GetMember("text".into()));
                    output.push(Instruction::NetRcHeaders);
                } else if self
                    .source
                    .as_ref()
                    .is_some_and(|source| source.uri == "pkl:base")
                    && self.member.as_str() == Some("#Undefined")
                {
                    // BaseNodes.Undefined uses undefinedValue(), without the
                    // property receiver carried by undefinedPropertyValue().
                    let mut error = RuntimeError::new(ErrorKind::Type, "Undefined value.")
                        .undefined_without_receiver();
                    // ExternalMemberNode's body has an unavailable source
                    // section. Its declaration remains available to reflection,
                    // but StackTraceGenerator omits this throwing body frame.
                    error.unavailable_origin = true;
                    output.push(Instruction::Fail(Box::new(error)));
                } else if self
                    .source
                    .as_ref()
                    .is_some_and(|source| source.uri == "pkl:reflect")
                    && let Some(operation) = reflection::Operation::binding(&self.member)
                {
                    output.push(Instruction::ReflectCall(operation));
                } else if self.resolved.standard_library
                    && self
                        .source
                        .as_ref()
                        .is_some_and(|source| source.uri == "pkl:net")
                    && let Some(operation) = net::Operation::method_binding(&self.member)
                {
                    output.push(Instruction::NetCall(operation));
                } else if self.resolved.standard_library
                    && self
                        .source
                        .as_ref()
                        .is_some_and(|source| source.uri == "pkl:syntax")
                    && let Some(operation) = syntax_stdlib::Operation::method_binding(&self.member)
                {
                    output.push(Instruction::SyntaxCall(operation));
                } else if self
                    .source
                    .as_ref()
                    .is_some_and(|source| source.uri == "pkl:json")
                    && self.member == "#Parser.parse"
                {
                    output.push(Instruction::JsonParse);
                } else if self.resolved.standard_library
                    && self
                        .source
                        .as_ref()
                        .is_some_and(|source| source.uri == "pkl:yaml")
                    && matches!(
                        self.member.as_str(),
                        Some("#Parser.parse" | "#Parser.parseAll")
                    )
                {
                    output.push(Instruction::YamlParse {
                        all: self.member == "#Parser.parseAll",
                    });
                } else if self.resolved.standard_library
                    && self
                        .source
                        .as_ref()
                        .is_some_and(|source| source.uri == "pkl:Benchmark")
                    && self.member.ends_with(".run")
                {
                    output.push(Instruction::BenchmarkRun);
                } else if self
                    .source
                    .as_ref()
                    .is_some_and(|source| source.uri == "pkl:jsonnet")
                    && self.resolved.standard_library
                    && matches!(
                        self.member.as_str(),
                        Some("#Renderer.renderDocument" | "#Renderer.renderValue")
                    )
                {
                    output.push(Instruction::RenderJsonnet {
                        document: self.member == "#Renderer.renderDocument",
                    });
                } else if self.resolved.standard_library
                    && self
                        .source
                        .as_ref()
                        .is_some_and(|source| source.uri == "pkl:protobuf")
                    && matches!(
                        self.member.as_str(),
                        Some(
                            "#Renderer.renderValue"
                                | "#Renderer.renderDocument"
                                | "#Renderer.renderType"
                        )
                    )
                {
                    output.push(if self.member == "#Renderer.renderType" {
                        Instruction::ProtobufRenderType
                    } else {
                        Instruction::RenderProtobuf {
                            document: self.member == "#Renderer.renderDocument",
                        }
                    });
                } else if self
                    .source
                    .as_ref()
                    .is_some_and(|source| source.uri == "pkl:pklbinary")
                    && self.resolved.standard_library
                    && matches!(
                        self.member.as_str(),
                        Some("#Renderer.renderDocument" | "#Renderer.renderValue")
                    )
                {
                    output.push(Instruction::RenderPklBinary {
                        document: self.member == "#Renderer.renderDocument",
                    });
                } else if self
                    .source
                    .as_ref()
                    .is_some_and(|source| source.uri == "pkl:xml")
                    && self.resolved.standard_library
                    && matches!(
                        self.member.as_str(),
                        Some("#Renderer.renderDocument" | "#Renderer.renderValue")
                    )
                {
                    output.push(Instruction::RenderXml {
                        document: self.member == "#Renderer.renderDocument",
                    });
                } else {
                    output.push(Instruction::AbstractMember {
                        name: self.member.clone(),
                        method: true,
                    });
                }
            }
            ExprKind::Int(value) => output.push(Instruction::Constant(Value::Int((*value).into()))),
            ExprKind::Float(value) => {
                output.push(Instruction::Constant(Value::Float((*value).into())))
            }
            ExprKind::Null => output.push(Instruction::Constant(Value::Null)),
            ExprKind::String(value) => {
                output.push(Instruction::Constant(Value::string(value.source_literal())))
            }
            ExprKind::Bool(value) => output.push(Instruction::Constant(Value::Bool(*value))),
            ExprKind::This => {
                output.push(if self.resolved.custom_this.contains(&expression.span) {
                    Instruction::LoadCustomThis
                } else {
                    Instruction::LoadThis
                })
            }
            ExprKind::Outer => output.push(Instruction::LoadOuter),
            ExprKind::Module => output.push(Instruction::LoadModule),
            ExprKind::Super => {
                return Err(RuntimeError::new(
                    ErrorKind::Unsupported,
                    "bare super is unsupported",
                ));
            }
            ExprKind::Name(name) => {
                if self.resolved.const_names.contains(&expression.span)
                    && !matches!(
                        self.resolved.names.get(&expression.span),
                        Some(Binding::AmbiguousProperty { .. })
                    )
                {
                    let (owner_depth, local, method) =
                        match self.resolved.names.get(&expression.span) {
                            Some(Binding::Property { owner_depth, local }) => {
                                (*owner_depth, *local, false)
                            }
                            Some(Binding::Method { owner_depth, local }) => {
                                (*owner_depth, *local, true)
                            }
                            Some(Binding::ImplicitThis) => (0, false, false),
                            Some(Binding::ImplicitMethod) => (0, false, true),
                            _ => return Err(invalid("invalid const member binding")),
                        };
                    output.push(Instruction::RequireConstProperty {
                        name: name.clone(),
                        owner_depth,
                        local,
                        method,
                    });
                }
                let name: PklString = name.clone();
                match self
                    .resolved
                    .names
                    .get(&expression.span)
                    .ok_or_else(|| invalid("missing static binding"))?
                {
                    Binding::BaseTypeAlias
                        if matches!(
                            name.as_str(),
                            Some(
                                "DataSizeUnit"
                                    | "DurationUnit"
                                    | "Charset"
                                    | "Comparable"
                                    | "Char"
                                    | "Uri"
                                    | "Mixin"
                            )
                        ) =>
                    {
                        output.push(Instruction::LoadBaseModule);
                        output.push(Instruction::GetMember(name));
                    }
                    Binding::BaseTypeAlias => output.push(Instruction::BuiltinTypeAlias(name)),
                    Binding::BaseClass => {
                        let ty = name
                            .as_str()
                            .and_then(reference::base_type)
                            .or_else(|| {
                                name.as_str()
                                    .and_then(builtins::id)
                                    .map(|id| TypeCheck::Class {
                                        module: None,
                                        id,
                                        name: name.clone(),
                                    })
                            })
                            .ok_or_else(|| unsupported_type("builtin class value"))?;
                        output.push(Instruction::BuiltinClass(Box::new(ty)));
                    }
                    Binding::BaseConstant => {
                        output.push(Instruction::Constant(Value::Float(if name == "NaN" {
                            f64::NAN.into()
                        } else {
                            f64::INFINITY.into()
                        })))
                    }
                    Binding::Lexical { depth, slot: 0 } => {
                        output.push(Instruction::LoadLocal(*depth))
                    }
                    Binding::Lexical { .. } => return Err(invalid("unsupported lexical slot")),
                    Binding::AmbiguousProperty { owner_depth } => {
                        output.push(Instruction::GetAmbiguousProperty {
                            name,
                            owner_depth: *owner_depth,
                            needs_const: self.resolved.const_names.contains(&expression.span),
                        })
                    }
                    Binding::Property { owner_depth, local } => {
                        output.push(Instruction::GetProperty {
                            name,
                            owner_depth: *owner_depth,
                            local: *local,
                        })
                    }
                    Binding::Method { owner_depth, local } => {
                        output.push(Instruction::GetMethodProperty {
                            name,
                            owner_depth: *owner_depth,
                            local: *local,
                        })
                    }
                    Binding::ImplicitMethod
                        if matches!(name.as_str(), Some("TODO" | "Undefined")) =>
                    {
                        output.push(Instruction::LoadBaseModule);
                        output.push(Instruction::GetMethod(name));
                    }
                    Binding::ImplicitMethod if name == "Regex" => {
                        output.push(Instruction::RegexConstructor)
                    }
                    Binding::ImplicitMethod if name == "IntSeq" => {
                        output.push(Instruction::IntSeqConstructor)
                    }
                    Binding::ImplicitMethod if name == "Pair" => {
                        output.push(Instruction::PairConstructor)
                    }
                    Binding::ImplicitMethod if name == "Null" => {
                        output.push(Instruction::NullConstructor)
                    }
                    Binding::ImplicitMethod => output.push(Instruction::GetImplicitMethod(name)),
                    Binding::ImplicitThis => output.push(Instruction::GetImplicitProperty(name)),
                    Binding::CustomThis => {
                        output.push(Instruction::LoadCustomThis);
                        output.push(Instruction::GetImplicitCustomProperty(name));
                    }
                    Binding::CustomMethod => {
                        output.push(Instruction::LoadCustomThis);
                        output.push(Instruction::GetImplicitCustomMethod(name));
                    }
                }
            }
            ExprKind::Object {
                parent,
                members,
                parameters,
            } => {
                if let Some(parent) = parent {
                    self.expression(parent, output)?;
                }
                let begin = output.len();
                self.collection_body(
                    members,
                    parameters,
                    crate::heap::CollectionKind::Dynamic,
                    parent.is_some(),
                    output,
                )?;
                if let Some(parent) = parent {
                    for index in begin..output.len() {
                        if matches!(
                            output[index],
                            Instruction::PrepareFunctionAmendment { .. }
                                | Instruction::BeginFunctionAmendment { .. }
                                | Instruction::BeginCollection { .. }
                                | Instruction::AmendEmpty
                        ) {
                            output.spans[index] = Some(parent.unparenthesized().span);
                        }
                        if matches!(
                            output[index],
                            Instruction::BeginCollection { .. } | Instruction::AmendEmpty
                        ) {
                            break;
                        }
                    }
                }
            }
            _ => unreachable!("expression continuation handles this syntax"),
        }
        Ok(())
    }
}

pub(crate) fn regex_string(value: &crate::pkl_regex::PklRegex) -> PklString {
    regex::string(value)
}

fn scalar_string(value: &Value) -> Result<PklString, RuntimeError> {
    Ok(match value {
        Value::Null | Value::NullWithDefault(_) => "null".into(),
        Value::Bool(value) => value.to_string().into(),
        Value::Int(value) => value.to_string().into(),
        Value::Float(value) => crate::numeric::double_to_string(**value).into(),
        Value::Duration(value) => value.to_string().into(),
        Value::DataSize(value) => value.to_string().into(),
        Value::Bytes(value) => value.to_string().into(),
        Value::IntSeq(value) => value.to_string().into(),
        Value::Regex(value) => regex::string(value),
        Value::String(value) => value.clone(),
        _ => {
            return Err(RuntimeError::new(
                ErrorKind::Unsupported,
                "object and function string conversion is not implemented",
            ));
        }
    })
}

fn type_error(
    expected: &TypeCheck,
    actual: &Value,
    module: &PklString,
    heap: &Heap,
) -> Result<RuntimeError, RuntimeError> {
    type_error_at_width(expected, actual, module, heap, 80)
}
fn class_type_arg_display(ty: &TypeCheck, module: &PklString, heap: &Heap) -> PklString {
    match ty.resolved() {
        TypeCheck::Nothing => "nothing".into(),
        TypeCheck::Unknown => "unknown".into(),
        TypeCheck::NonNull => "NonNull".into(),
        TypeCheck::IntegerAlias { name, .. } => name.clone(),
        TypeCheck::StringLiteral(value) => value.quoted(),
        TypeCheck::Nullable(inner) => {
            let needs_parens = matches!(
                inner.resolved(),
                TypeCheck::Union { .. }
                    | TypeCheck::Function {
                        parameters: Some(_),
                        parameterized: true,
                        ..
                    }
            );
            let inner_text = class_type_arg_display(inner, module, heap);
            if needs_parens {
                PklString::join(&["(".into(), inner_text, ")?".into()], "")
            } else {
                inner_text.concat(&"?".into())
            }
        }
        TypeCheck::Union { types, .. } => {
            let parts: Vec<_> = types
                .iter()
                .map(|t| class_type_arg_display(t, module, heap))
                .collect();
            PklString::join(&parts, " | ")
        }
        TypeCheck::Constrained {
            base, constraints, ..
        } => {
            let base_text = class_type_arg_display(base, module, heap);
            let parts: Vec<_> = constraints
                .iter()
                .map(|c| c.source.entire().to_pkl_string())
                .collect();
            PklString::join(
                &[
                    base_text,
                    "(".into(),
                    PklString::join(&parts, ", "),
                    ")".into(),
                ],
                "",
            )
        }
        TypeCheck::ClassType(inner) => PklString::join(
            &[
                "Class<".into(),
                class_type_arg_display(inner, module, heap),
                ">".into(),
            ],
            "",
        ),
        TypeCheck::ParameterizedCollection { kind, arguments } => {
            let parts: Vec<_> = arguments
                .iter()
                .map(|(t, _)| class_type_arg_display(t, module, heap))
                .collect();
            PklString::join(
                &[
                    format!("{kind:?}<").into(),
                    PklString::join(&parts, ", "),
                    ">".into(),
                ],
                "",
            )
        }
        TypeCheck::CollectionBase { arguments } if !arguments.is_empty() => {
            let parts: Vec<_> = arguments
                .iter()
                .map(|(t, _)| class_type_arg_display(t, module, heap))
                .collect();
            PklString::join(
                &[
                    "Collection<".into(),
                    PklString::join(&parts, ", "),
                    ">".into(),
                ],
                "",
            )
        }
        TypeCheck::Pair { arguments } if !arguments.is_empty() => {
            let parts: Vec<_> = arguments
                .iter()
                .map(|(t, _)| class_type_arg_display(t, module, heap))
                .collect();
            PklString::join(
                &["Pair<".into(), PklString::join(&parts, ", "), ">".into()],
                "",
            )
        }
        TypeCheck::Function {
            parameters: Some(params),
            result,
            parameterized: true,
            ..
        } => {
            let parts: Vec<_> = params
                .iter()
                .map(|t| class_type_arg_display(t, module, heap))
                .collect();
            PklString::join(
                &[
                    "(".into(),
                    PklString::join(&parts, ", "),
                    ") -> ".into(),
                    class_type_arg_display(result, module, heap),
                ],
                "",
            )
        }
        TypeCheck::Function {
            parameters: None,
            result,
            parameterized: true,
            ..
        } => PklString::join(
            &[
                "Function<".into(),
                class_type_arg_display(result, module, heap),
                ">".into(),
            ],
            "",
        ),
        TypeCheck::VarArgs { element, .. } => PklString::join(
            &[
                "VarArgs<".into(),
                class_type_arg_display(element, module, heap),
                ">".into(),
            ],
            "",
        ),
        TypeCheck::Reference { domain, referent } => PklString::join(
            &[
                "pkl.ref#Reference<".into(),
                class_type_arg_display(domain, module, heap),
                ", ".into(),
                class_type_arg_display(referent, module, heap),
                ">".into(),
            ],
            "",
        ),
        TypeCheck::Alias(inner) | TypeCheck::GenericAlias(inner) => {
            class_type_arg_display(inner, module, heap)
        }
        TypeCheck::NamedAlias {
            name, arguments, ..
        } => {
            let base = crate::heap::display_class_name(module, name.clone());
            if arguments.is_empty() {
                base
            } else {
                let parts: Vec<_> = arguments
                    .iter()
                    .map(|t| class_type_arg_display(t, module, heap))
                    .collect();
                PklString::join(
                    &[base, "<".into(), PklString::join(&parts, ", "), ">".into()],
                    "",
                )
            }
        }
        other => type_name_value_with_heap(other, module, Some(heap)),
    }
}

fn type_error_at_width(
    expected: &TypeCheck,
    actual: &Value,
    module: &PklString,
    heap: &Heap,
    limit: usize,
) -> Result<RuntimeError, RuntimeError> {
    if let TypeCheck::ClassType(inner) = expected.unaliased() {
        let Value::Class(actual_class_id) = actual else {
            return type_error_at_width(
                &TypeCheck::MetaClass("Class".into()),
                actual,
                module,
                heap,
                limit,
            );
        };
        let actual_display = heap.class_display_name(*actual_class_id)?;
        let rendered_actual = PklString::join(&["Class<".into(), actual_display, ">".into()], "");
        return match classes::resolve_class_type_target(inner) {
            Some(classes::ClassTypeTarget::Declared(expected_id)) => {
                let expected_display =
                    type_name_value_with_heap(inner.unaliased(), module, Some(heap));
                let rendered_expected =
                    PklString::join(&["Class<".into(), expected_display, ">".into()], "");
                if let Some(expected_class_id) = heap.find_class(expected_id)
                    && heap.class_qualified_name(expected_class_id)?
                        == heap.class_qualified_name(*actual_class_id)?
                    && let Some(expected_uri) =
                        heap.class_definition(expected_class_id)?.origin_uri.clone()
                    && let Some(actual_uri) =
                        heap.class_definition(*actual_class_id)?.origin_uri.clone()
                {
                    let module_class = heap.class_simple_name(*actual_class_id)? == "ModuleClass";
                    let qualifier = if module_class {
                        "` defined by module `"
                    } else {
                        "` defined in module `"
                    };
                    return Ok(RuntimeError::new(
                        ErrorKind::Type,
                        PklString::join(
                            &[
                                "Module version conflict: Expected value of type `".into(),
                                rendered_expected.clone(),
                                qualifier.into(),
                                expected_uri,
                                "`, but got type `".into(),
                                rendered_expected,
                                qualifier.into(),
                                actual_uri,
                                "`.\n".into(),
                            ],
                            "",
                        ),
                    ));
                }
                Ok(RuntimeError::new(
                    ErrorKind::Type,
                    PklString::join(
                        &[
                            "Expected value of type `".into(),
                            rendered_expected,
                            "`, but got type `".into(),
                            rendered_actual,
                            "`.".into(),
                        ],
                        "",
                    ),
                ))
            }
            Some(classes::ClassTypeTarget::Builtin(_)) | Some(classes::ClassTypeTarget::Any) => {
                let expected_display =
                    type_name_value_with_heap(inner.unaliased(), module, Some(heap));
                let rendered_expected =
                    PklString::join(&["Class<".into(), expected_display, ">".into()], "");
                Ok(RuntimeError::new(
                    ErrorKind::Type,
                    PklString::join(
                        &[
                            "Expected value of type `".into(),
                            rendered_expected,
                            "`, but got type `".into(),
                            rendered_actual,
                            "`.".into(),
                        ],
                        "",
                    ),
                ))
            }
            None => {
                let rendered_expected = PklString::join(
                    &[
                        "Class<".into(),
                        class_type_arg_display(inner, module, heap),
                        ">".into(),
                    ],
                    "",
                );
                let mut error = RuntimeError::new(
                    ErrorKind::Type,
                    PklString::join(
                        &[
                            "Expected value of type `".into(),
                            rendered_expected,
                            "`, but got type `".into(),
                            rendered_actual,
                            "`.".into(),
                        ],
                        "",
                    ),
                );
                error.hint = Some(
                    "A `Class` type check can only succeed when its type argument is an un-parameterized class, `unknown`, `module`, `this`, or an alias to one of those types."
                        .into(),
                );
                Ok(error)
            }
        };
    }
    // Java's Simple mismatch compares the complete qualified-name string, not
    // separate module/name fields or class IDs. The failed nominal check has
    // already established that this value does not have the expected type.
    let version_conflict = (|| {
        let (TypeCheck::Class { id, .. }, Value::Object(actual_id)) =
            (expected.unaliased(), actual)
        else {
            return None;
        };
        if !classes::typed_instance(heap, *actual_id).ok()? {
            return None;
        }
        let expected_id = heap.find_class(*id)?;
        // Use the value's actual class handle, as VmTyped.getVmClass() does.
        let actual_class_id = heap.object_class(*actual_id).ok()??;
        let actual_class = heap.class_definition(actual_class_id).ok()?;
        if heap.class_qualified_name(expected_id).ok()?
            != heap.class_qualified_name(actual_class_id).ok()?
        {
            return None;
        }
        let expected_uri = heap
            .class_definition(expected_id)
            .ok()?
            .origin_uri
            .clone()?;
        let actual_uri = actual_class.origin_uri.clone()?;
        // PClassInfo.isModuleClass tests the simple class name, including its
        // unusual behavior for a user class literally named ModuleClass.
        let module_class = heap.class_simple_name(actual_class_id).ok()? == "ModuleClass";
        Some((expected_uri, actual_uri, module_class))
    })();
    if let Some((expected_uri, actual_uri, module_class)) = version_conflict {
        let rendered = type_name_value_with_heap(expected, module, Some(heap));
        let qualifier = if module_class {
            "` defined by module `"
        } else {
            "` defined in module `"
        };
        return Ok(RuntimeError::new(
            ErrorKind::Type,
            PklString::join(
                &[
                    "Module version conflict: Expected value of type `".into(),
                    rendered.clone(),
                    qualifier.into(),
                    expected_uri.clone(),
                    "`, but got type `".into(),
                    rendered,
                    qualifier.into(),
                    actual_uri.clone(),
                    "`.\n".into(),
                ],
                "",
            ),
        ));
    }
    let actual_reference = if let Value::Object(id) = actual {
        heap.get(*id)?.reference()
    } else {
        None
    };
    let actual_type = if matches!(expected.unaliased(), TypeCheck::Reference { .. })
        && let Some(reference) = actual_reference
    {
        reference::export_type_name_value(reference, heap, module)?
    } else {
        crate::diagnostic_values::type_name(actual, heap, module)?
    };
    let value = crate::diagnostic_values::render_string(actual, heap, module, limit)?;
    if matches!(expected.unaliased(), TypeCheck::Nothing) {
        return Ok(RuntimeError::new(ErrorKind::Type, PklString::join(&[
            "Expected `nothing`, but got type `".into(), actual_type,
            "`.\n\n`nothing` is typically used as the return type of functions that throw errors.\nValue: ".into(), value
        ], "")));
    }
    let inline_value = matches!(
        expected.resolved(),
        TypeCheck::Union {
            string_literals: true,
            ..
        }
    ) && matches!(actual, Value::String(_));
    let expected = if matches!(expected.unaliased(), TypeCheck::Reference { .. })
        && actual_reference.is_some()
    {
        reference::type_name_value(expected, module)
    } else {
        type_name_value_with_heap(expected, module, Some(heap))
    };
    Ok(RuntimeError::new(
        ErrorKind::Type,
        if actual.is_null() {
            PklString::join(
                &[
                    "Expected value of type `".into(),
                    expected,
                    "`, but got `null`.".into(),
                ],
                "",
            )
        } else if inline_value {
            PklString::join(
                &[
                    "Expected value of type `".into(),
                    expected,
                    "`, but got `".into(),
                    value,
                    "`.".into(),
                ],
                "",
            )
        } else {
            PklString::join(
                &[
                    "Expected value of type `".into(),
                    expected,
                    "`, but got type `".into(),
                    actual_type,
                    "`.\nValue: ".into(),
                    value,
                ],
                "",
            )
        },
    ))
}

fn type_name_value(ty: &TypeCheck, module: &PklString) -> PklString {
    type_name_value_with_heap(ty, module, None)
}

const MAX_TYPE_NAME_DISPLAY_BYTES: usize = 1024 * 1024;

fn type_name_value_with_heap(ty: &TypeCheck, module: &PklString, heap: Option<&Heap>) -> PklString {
    enum Part<'a> {
        Type(&'a TypeCheck),
        Text(PklString),
    }
    let mut pending = vec![Part::Type(ty)];
    let mut result = crate::pkl_string::PklStringBuilder::default();
    let mut written_bytes = 0usize;
    while let Some(part) = pending.pop() {
        if written_bytes >= MAX_TYPE_NAME_DISPLAY_BYTES {
            result.push_str("...");
            break;
        }
        let ty = match part {
            Part::Text(text) => {
                written_bytes = written_bytes.saturating_add(text.len_bytes());
                result.push_value(&text);
                continue;
            }
            Part::Type(ty) => ty.resolved(),
        };
        let text: PklString = match ty {
            TypeCheck::Unknown => "unknown".into(),
            TypeCheck::MethodParameter { name, .. } | TypeCheck::Parameter { name, .. } => {
                name.clone()
            }
            TypeCheck::VarArgs { .. } => "VarArgs".into(),
            TypeCheck::MetaClass(name) => name.clone(),
            TypeCheck::ClassType(_) => "Class".into(),
            TypeCheck::Nothing => "nothing".into(),
            TypeCheck::Function { parameters, .. } => parameters.as_ref().map_or_else(
                || "Function".into(),
                |p| format!("Function{}", p.len()).into(),
            ),
            TypeCheck::NamedAlias { expanded, .. }
            | TypeCheck::Alias(expanded)
            | TypeCheck::GenericAlias(expanded)
            | TypeCheck::Constrained { base: expanded, .. } => {
                pending.push(Part::Type(expanded));
                continue;
            }
            TypeCheck::IntegerAlias { name, .. } => name.clone(),
            TypeCheck::RefDomain => "pkl.ref#AbstractDomain".into(),
            TypeCheck::Reference { .. } => "pkl.ref#Reference".into(),
            TypeCheck::Class {
                id,
                name,
                module: declaring_module,
            } => {
                if builtins::name(*id).is_some() || classes::base_class_name(*id).is_some() {
                    name.clone()
                } else if heap
                    .and_then(|heap| {
                        heap.find_class(*id).and_then(|class| {
                            heap.get_class(class)
                                .ok()
                                .and_then(|class| heap.get(class.prototype).ok())
                        })
                    })
                    .is_some_and(|prototype| prototype.is_module)
                {
                    let mod_name = if name == "ModuleClass" {
                        declaring_module.as_ref().unwrap_or(module)
                    } else {
                        name
                    };
                    crate::heap::display_class_name(mod_name, "ModuleClass")
                } else {
                    crate::heap::display_class_name(
                        declaring_module.as_ref().unwrap_or(module),
                        name,
                    )
                }
            }
            TypeCheck::Collection(kind) | TypeCheck::ParameterizedCollection { kind, .. } => {
                format!("{kind:?}").into()
            }
            TypeCheck::Pair { .. } => "Pair".into(),
            TypeCheck::CollectionBase { .. } => "Collection".into(),
            TypeCheck::StringLiteral(value) => {
                let q = value.quoted();
                written_bytes = written_bytes.saturating_add(q.len_bytes());
                result.push_value(&q);
                continue;
            }
            TypeCheck::Nullable(inner) => {
                pending.push(Part::Text("?".into()));
                pending.push(Part::Type(inner));
                continue;
            }
            TypeCheck::Union {
                types,
                string_literals: true,
                ..
            } => {
                let mut seen = std::collections::BTreeSet::new();
                for ty in types {
                    let TypeCheck::StringLiteral(value) = ty.resolved() else {
                        unreachable!("literal union metadata")
                    };
                    if seen.insert(value.clone()) {
                        if seen.len() > 1 {
                            result.push('|');
                            written_bytes = written_bytes.saturating_add(1);
                        }
                        let q = value.quoted();
                        written_bytes = written_bytes.saturating_add(q.len_bytes());
                        result.push_value(&q);
                        if written_bytes >= MAX_TYPE_NAME_DISPLAY_BYTES {
                            break;
                        }
                    }
                }
                continue;
            }
            TypeCheck::Union { types, .. } => {
                for (index, ty) in types.iter().enumerate().rev() {
                    pending.push(Part::Type(ty));
                    if index > 0 {
                        pending.push(Part::Text("|".into()));
                    }
                }
                continue;
            }
            _ => format!("{ty:?}").into(),
        };
        written_bytes = written_bytes.saturating_add(text.len_bytes());
        result.push_value(&text);
    }
    result.finish()
}

fn value_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null | Value::NullWithDefault(_) => "Null",
        Value::Bool(_) => "Boolean",
        Value::Int(_) => "Int",
        Value::Float(_) => "Float",
        Value::Duration(_) => "Duration",
        Value::DataSize(_) => "DataSize",
        Value::String(_) => "String",
        Value::Bytes(_) => "Bytes",
        Value::IntSeq(_) => "IntSeq",
        Value::Regex(_) => "Regex",
        Value::Object(_) => "Dynamic",
        Value::Function(_) => "Function",
        Value::Class(_) => "Class",
        Value::TypeAlias(_) => "TypeAlias",
    }
}

fn display_value(value: &Value) -> PklString {
    match value {
        Value::String(value) => value.quoted(),
        _ => scalar_string(value).unwrap_or_else(|_| value_type_name(value).into()),
    }
}

fn unary_error(operator: &str, operand: &Value) -> RuntimeError {
    RuntimeError::with_program_values(
        ErrorKind::Type,
        format!(
            "Operator `{operator}` is not defined for operand type `{}`.",
            value_type_name(operand)
        ),
        &[("Operand", display_value(operand))],
    )
}

fn binary_error(
    operator: &str,
    left: &Value,
    right: &Value,
    heap: &Heap,
    module: &PklString,
) -> Result<RuntimeError, RuntimeError> {
    let headline = PklString::from(format!(
        "Operator `{operator}` is not defined for operand types `"
    ))
    .concat(&crate::diagnostic_values::type_name(left, heap, module)?)
    .concat(&"` and `".into())
    .concat(&crate::diagnostic_values::type_name(right, heap, module)?)
    .concat(&"`.".into());
    let left_val = crate::diagnostic_values::render_string(left, heap, module, 80)?;
    let right_val = crate::diagnostic_values::render_string(right, heap, module, 80)?;
    Ok(RuntimeError::with_program_values(
        ErrorKind::Type,
        headline,
        &[("Left operand", left_val), ("Right operand", right_val)],
    ))
}

fn operator_name(instruction: &Instruction) -> &'static str {
    match instruction {
        Instruction::Add | Instruction::AddIntConstant(_) => "+",
        Instruction::Subtract => "-",
        Instruction::Multiply => "*",
        Instruction::Divide => "/",
        Instruction::IntegerDivide => "~/",
        Instruction::Remainder => "%",
        Instruction::Power => "**",
        Instruction::Less => "<",
        Instruction::LessEqual => "<=",
        Instruction::Greater => ">",
        Instruction::GreaterEqual => ">=",
        _ => "unknown",
    }
}

fn internal_varargs_error() -> RuntimeError {
    RuntimeError::new(
        ErrorKind::Type,
        "Class `VarArgs` can only be used by the standard library.",
    )
}

fn unsupported_type(feature: &str) -> RuntimeError {
    RuntimeError::new(
        ErrorKind::Unsupported,
        format!("{feature} are not implemented"),
    )
}

impl<'a> Compiler<'a> {
    fn compile_reference_type(
        &self,
        ty: &crate::syntax::Type,
        arguments: &[TypeCheck],
    ) -> Result<TypeCheck, RuntimeError> {
        let crate::syntax::TypeKind::Named {
            path, name_spans, ..
        } = &ty.kind
        else {
            unreachable!()
        };
        Ok(match path[1].as_str() {
            Some("AbstractDomain") if arguments.is_empty() => TypeCheck::RefDomain,
            Some("Access") if arguments.is_empty() => TypeCheck::Class {
                module: None,
                id: reference::ACCESS_ID,
                name: "Access".into(),
            },
            Some("Reference") if arguments.is_empty() => TypeCheck::Reference {
                domain: Box::new(TypeCheck::Unknown),
                referent: Box::new(TypeCheck::Unknown),
            },
            Some("Reference") if arguments.len() == 2 => TypeCheck::Reference {
                domain: Box::new(arguments[0].clone()),
                referent: Box::new(arguments[1].clone()),
            },
            Some("AbstractDomain" | "Reference" | "Access") => {
                return Err(RuntimeError::new(
                    ErrorKind::Type,
                    expected_type_arguments_msg(
                        if path[1] == "Reference" { 2 } else { 0 },
                        arguments.len(),
                    ),
                ));
            }
            _ => {
                return Err(RuntimeError::new(
                    ErrorKind::Type,
                    format!("Cannot find type `{}` in module `pkl.ref`.", path[1]),
                )
                .at(name_spans[1]));
            }
        })
    }

    #[inline]
    fn find_type(
        &self,
        name: &PklString,
        _limit: usize,
    ) -> Option<(&'a crate::syntax::Member, usize)> {
        // ResolveSimpleDeclaredTypeNode starts at the enclosing module. Ordinary
        // module properties can shadow types, but locals/parameters/class members cannot.
        self.type_lookup.get(name).map(|&member| (member, 0))
    }

    fn initialize_member_types(
        &mut self,
        members: &[crate::syntax::Member],
        methods: bool,
        output: &mut Code,
    ) -> Result<(), RuntimeError> {
        for member in members {
            if let Some(ty) = &member.ty {
                self.initialize_type_resolution(ty, output);
            }
            if methods
                && let crate::syntax::ExprKind::Function {
                    type_parameters,
                    parameters,
                    return_type,
                    method: true,
                    ..
                } = &member.expr.kind
            {
                let pushed = !type_parameters.is_empty();
                if pushed {
                    let scope = type_parameters
                        .iter()
                        .enumerate()
                        .map(|(index, tp)| (tp.name.clone(), (usize::MAX, index)))
                        .collect();
                    self.method_type_parameters.push(scope);
                }
                for ty in parameters
                    .iter()
                    .filter_map(|parameter| parameter.ty.as_ref())
                    .chain(return_type.iter())
                {
                    self.initialize_type_resolution(ty, output);
                }
                if pushed {
                    self.method_type_parameters.pop();
                }
            }
        }
        Ok(())
    }

    /// Compile the authored resolution order separately from the expanded check.
    /// A declaration executes at its position in this plan, before later names
    /// are resolved. Failures remain VM instructions, so published declarations
    /// survive and ordinary lazy members can retry through the same scheduler.
    fn initialize_type_resolution(&mut self, ty: &crate::syntax::Type, output: &mut Code) {
        self.initialize_type_resolution_with_parameters(
            ty,
            &self.active_type_parameters.clone(),
            output,
            ReferenceUseSite::Declaration,
        );
    }

    fn initialize_type_resolution_with_parameters(
        &mut self,
        ty: &crate::syntax::Type,
        parameters: &BTreeMap<PklString, TypeCheck>,
        output: &mut Code,
        use_site: ReferenceUseSite,
    ) {
        if let Err(failure) = self.type_resolution_plan(ty, parameters, output, use_site) {
            let (error, span) = *failure;
            output.push_at(Instruction::Fail(Box::new(error.at(span))), span);
        }
    }

    fn type_resolution_plan(
        &mut self,
        ty: &crate::syntax::Type,
        parameters: &BTreeMap<PklString, TypeCheck>,
        output: &mut Code,
        use_site: ReferenceUseSite,
    ) -> Result<(), Box<(RuntimeError, Span)>> {
        let reference_start = self.program.type_recipes.next_id();
        let check =
            self.compile_type_at(ty, self.type_scopes.len(), &mut BTreeSet::new(), parameters);
        self.reference_usage_context(reference_start, ty, use_site);
        self.type_resolution_plan_with_check(ty, check.as_ref().ok(), parameters, output, use_site)
    }

    fn type_resolution_plan_with_check(
        &mut self,
        ty: &crate::syntax::Type,
        compiled: Option<&TypeCheck>,
        parameters: &BTreeMap<PklString, TypeCheck>,
        output: &mut Code,
        use_site: ReferenceUseSite,
    ) -> Result<(), Box<(RuntimeError, Span)>> {
        use crate::syntax::{ExprKind, TypeKind};
        if let Some(check) = compiled
            && check.has_declared()
        {
            // An expanded alias can contain a runtime-qualified declaration.
            // Initialize its authored declaration before materializing that
            // expansion, just as in the ordinary named-alias path below. The
            // alias call target owns resolution errors and partial publication.
            if let TypeKind::Named {
                path,
                arguments,
                name_spans,
            } = &ty.kind
                && path.len() == 1
                && !(arguments.is_empty() && parameters.contains_key(&path[0]))
                && let Some((member, _)) = self.find_type(&path[0], self.type_scopes.len())
                && matches!(member.expr.kind, ExprKind::TypeAlias { .. })
            {
                output.push_at(
                    Instruction::ResolveClassType {
                        name: member.name.clone(),
                        local: crate::syntax::modifier_flags(&member.modifiers)
                            & crate::syntax::ModifierKind::Local.flag()
                            != 0,
                    },
                    name_spans[0],
                );
                for argument in arguments {
                    self.type_resolution_plan(argument, parameters, output, use_site)?;
                }
                output.push_at(Instruction::CheckTypeAliasInitialized, ty.span);
            }
            // Class resolution and arity precede argument resolution. Unlike
            // aliases, canonical Class<T> erases the argument entirely.
            if let TypeKind::Named {
                path, arguments, ..
            } = &ty.kind
                && path.len() > 1
                && !arguments.is_empty()
            {
                let TypeCheck::Declared { recipe, .. } = check.resolved() else {
                    unreachable!("qualified type is a declaration recipe")
                };
                let recipe = *recipe;
                let gate = output.len();
                output.push_at(
                    Instruction::PrepareTypeArguments { recipe, end: 0 },
                    ty.span,
                );
                for argument in arguments {
                    if let Err(failure) =
                        self.type_resolution_plan(argument, parameters, output, use_site)
                    {
                        let (error, span) = *failure;
                        output.push_at(Instruction::Fail(Box::new(error.at(span))), span);
                        break;
                    }
                }
                output[gate] = Instruction::PrepareTypeArguments {
                    recipe,
                    end: output.len(),
                };
            }
            if matches!(&ty.kind, TypeKind::This)
                && !self.resolved.this_type_classes.contains_key(&ty.span)
            {
                return Ok(());
            }
            output.push_at(Instruction::ResolveType(Box::new(check.clone())), ty.span);
            // The actual receiver determines whether this is Reference. Its
            // substituted arguments must be validated at the authored type
            // use, before evaluating the value being tested or cast.
            output.push_at(
                Instruction::ValidateTypeArguments {
                    ty: Box::new(check.clone()),
                    aliases: self.alias_frames.clone(),
                },
                ty.span,
            );
            return Ok(());
        }
        if let Some(check) = compiled {
            // `compile_type_at(ty)` already succeeded and produced no `Declared`
            // references, so no child can fail or introduce a runtime type recipe.
            // Walk only the syntax tree to emit declaration-resolution instructions
            // without recompiling every child or recompiling `ty` at the bottom.
            self.emit_resolved_type_declarations(ty, parameters, output);
            if check.has_deferred_reference_validation() {
                output.push_at(
                    Instruction::ValidateTypeArguments {
                        ty: Box::new(check.clone()),
                        aliases: self.alias_frames.clone(),
                    },
                    ty.span,
                );
            }
            return Ok(());
        }
        match &ty.kind {
            TypeKind::Named {
                path,
                arguments,
                name_spans,
            } => {
                let parameter = path.len() == 1
                    && arguments.is_empty()
                    && (parameters.contains_key(&path[0])
                        || self
                            .method_type_parameters
                            .iter()
                            .rev()
                            .any(|scope| scope.contains_key(&path[0])));
                let declaration = (!parameter && path.len() == 1)
                    .then(|| self.find_type(&path[0], self.type_scopes.len()))
                    .flatten()
                    .map(|(member, _)| member);
                let alias = declaration
                    .as_ref()
                    .is_some_and(|member| matches!(member.expr.kind, ExprKind::TypeAlias { .. }));
                if let Some(member) = &declaration
                    && matches!(
                        member.expr.kind,
                        ExprKind::Class { .. } | ExprKind::TypeAlias { .. }
                    )
                {
                    output.push_at(
                        Instruction::ResolveClassType {
                            name: member.name.clone(),
                            local: crate::syntax::modifier_flags(&member.modifiers)
                                & crate::syntax::ModifierKind::Local.flag()
                                != 0,
                        },
                        name_spans[0],
                    );
                    // Parameterized aliases resolve actual arguments before testing
                    // initialization or arity. Keep the alias value on the VM stack
                    // across those child plans; suspension and GC already trace it.
                    if !alias {
                        output.push(Instruction::Pop);
                    }
                }
                if !alias && compiled.is_none() {
                    // Class arity and missing base names precede argument resolution.
                    // Unknown placeholders validate only this node, without resolving
                    // its authored arguments ahead of their position in the plan.
                    let mut base = ty.clone();
                    if let TypeKind::Named { arguments, .. } = &mut base.kind {
                        for argument in arguments {
                            argument.kind = TypeKind::Unknown;
                        }
                    }
                    self.compile_type_at(
                        &base,
                        self.type_scopes.len(),
                        &mut BTreeSet::new(),
                        parameters,
                    )
                    .map_err(|error| Box::new((error, ty.span)))?;
                }
                // The builtin Class erases its argument without resolving it.
                // A declaration or type parameter named Class retains its own policy.
                let erases_arguments =
                    !parameter && declaration.is_none() && path.len() == 1 && path[0] == "Class";
                if !erases_arguments {
                    for argument in arguments {
                        self.type_resolution_plan(argument, parameters, output, use_site)?;
                    }
                }
                if alias {
                    output.push_at(Instruction::CheckTypeAliasInitialized, ty.span);
                }
            }
            TypeKind::Nullable(inner) | TypeKind::Constrained { base: inner, .. } => {
                self.type_resolution_plan(inner, parameters, output, use_site)?;
            }
            TypeKind::Union { types, .. } => {
                for ty in types {
                    self.type_resolution_plan(ty, parameters, output, use_site)?;
                }
            }
            TypeKind::Function {
                parameters: arguments,
                return_type,
            } => {
                for ty in arguments {
                    self.type_resolution_plan(ty, parameters, output, use_site)?;
                }
                self.type_resolution_plan(return_type, parameters, output, use_site)?;
            }
            _ => {}
        }
        // Validation that depends on resolved arguments (including alias
        // instantiation and Reference constraints) occurs after child resolution.
        let check = self
            .compile_type_at(ty, self.type_scopes.len(), &mut BTreeSet::new(), parameters)
            .map_err(|error| Box::new((error, ty.span)))?;
        if check.has_deferred_reference_validation() {
            output.push_at(
                Instruction::ValidateTypeArguments {
                    ty: Box::new(check),
                    aliases: self.alias_frames.clone(),
                },
                ty.span,
            );
        }
        Ok(())
    }

    fn emit_resolved_type_declarations(
        &self,
        ty: &crate::syntax::Type,
        parameters: &BTreeMap<PklString, TypeCheck>,
        output: &mut Code,
    ) {
        use crate::syntax::{ExprKind, TypeKind};
        match &ty.kind {
            TypeKind::Named {
                path,
                arguments,
                name_spans,
            } => {
                let parameter = path.len() == 1
                    && arguments.is_empty()
                    && (parameters.contains_key(&path[0])
                        || self
                            .method_type_parameters
                            .iter()
                            .rev()
                            .any(|scope| scope.contains_key(&path[0])));
                let declaration = (!parameter && path.len() == 1)
                    .then(|| self.find_type(&path[0], self.type_scopes.len()))
                    .flatten()
                    .map(|(member, _)| member);
                let alias = declaration
                    .as_ref()
                    .is_some_and(|member| matches!(member.expr.kind, ExprKind::TypeAlias { .. }));
                if let Some(member) = &declaration
                    && matches!(
                        member.expr.kind,
                        ExprKind::Class { .. } | ExprKind::TypeAlias { .. }
                    )
                {
                    output.push_at(
                        Instruction::ResolveClassType {
                            name: member.name.clone(),
                            local: crate::syntax::modifier_flags(&member.modifiers)
                                & crate::syntax::ModifierKind::Local.flag()
                                != 0,
                        },
                        name_spans[0],
                    );
                    if !alias {
                        output.push(Instruction::Pop);
                    }
                }
                let erases_arguments =
                    !parameter && declaration.is_none() && path.len() == 1 && path[0] == "Class";
                if !erases_arguments {
                    for argument in arguments {
                        self.emit_resolved_type_declarations(argument, parameters, output);
                    }
                }
                if alias {
                    output.push_at(Instruction::CheckTypeAliasInitialized, ty.span);
                }
            }
            TypeKind::Nullable(inner) | TypeKind::Constrained { base: inner, .. } => {
                self.emit_resolved_type_declarations(inner, parameters, output);
            }
            TypeKind::Union { types, .. } => {
                for item in types {
                    self.emit_resolved_type_declarations(item, parameters, output);
                }
            }
            TypeKind::Function {
                parameters: arguments,
                return_type,
            } => {
                for item in arguments {
                    self.emit_resolved_type_declarations(item, parameters, output);
                }
                self.emit_resolved_type_declarations(return_type, parameters, output);
            }
            _ => {}
        }
    }

    fn resolve_expression_type(
        &mut self,
        ty: &crate::syntax::Type,
        output: &mut Code,
    ) -> Option<TypeCheck> {
        // Let/function/collection/amendment parameter annotations retain the
        // declaration usage frame. Keep the established two-argument entrypoint
        // for callers outside compiler_expressions.rs.
        self.resolve_expression_type_for_use_site(ty, output, ReferenceUseSite::Declaration)
    }

    fn resolve_expression_type_for_use_site(
        &mut self,
        ty: &crate::syntax::Type,
        output: &mut Code,
        use_site: ReferenceUseSite,
    ) -> Option<TypeCheck> {
        let params = self.active_type_parameters.clone();
        let reference_start = self.program.type_recipes.next_id();
        let check = self.compile_type_at(ty, self.type_scopes.len(), &mut BTreeSet::new(), &params);
        self.reference_usage_context(reference_start, ty, use_site);
        if let Err(failure) =
            self.type_resolution_plan_with_check(ty, check.as_ref().ok(), &params, output, use_site)
        {
            let (error, span) = *failure;
            output.push_at(Instruction::Fail(Box::new(error.at(span))), span);
        }
        match check {
            Ok(check) => Some(check),
            Err(error) => {
                output.push_at(Instruction::Fail(Box::new(error.at(ty.span))), ty.span);
                None
            }
        }
    }

    fn reference_usage_context(
        &mut self,
        start: usize,
        ty: &crate::syntax::Type,
        use_site: ReferenceUseSite,
    ) {
        let expression_member = if matches!(use_site, ReferenceUseSite::ExpressionCastOrTest)
            && self.program.type_recipes.iter_from(start).any(
                |recipe| matches!(&recipe.reference, Some(Err(error)) if !error.frames.is_empty()),
            ) {
            Some(self.member.clone())
        } else {
            None
        };
        for recipe in self.program.type_recipes.iter_from_mut(start) {
            if let Some(Err(error)) = &mut recipe.reference
                && !error.frames.is_empty()
            {
                let span = if expression_member.is_some() {
                    ty.span
                } else if error.message
                    == "`Reference` referent type argument may not include type constraints."
                {
                    match &ty.kind {
                        crate::syntax::TypeKind::Named {
                            path,
                            name_spans,
                            arguments,
                        } if path.len() == 1
                            && !arguments.iter().any(authored_type_constraints) =>
                        {
                            name_spans[0]
                        }
                        _ => ty.span,
                    }
                } else {
                    ty.span
                };
                // Alias initialization can validate a qualified Reference before the
                // alias is expanded at its caller. That authored use still belongs to
                // the enclosing alias body (TypeNode.ownerAlias), not the module frame.
                let member = self
                    .resolved
                    .module
                    .members
                    .iter()
                    .find_map(|member| match &member.expr.kind {
                        crate::syntax::ExprKind::TypeAlias { ty: body, .. }
                            if body.span.start <= ty.span.start && ty.span.end <= body.span.end =>
                        {
                            Some(
                                PklString::from("#").concat(
                                    &self
                                        .resolved
                                        .module
                                        .source
                                        .entire()
                                        .range(member.name_span.start..member.name_span.end)
                                        .to_pkl_string(),
                                ),
                            )
                        }
                        _ => None,
                    })
                    // Declaration types resolve in their class/module initializer;
                    // expression types resolve in the current executable member.
                    // Both use the active lexical owner after alias ownership wins.
                    .unwrap_or_else(|| self.member.clone());
                error.frames.push(RuntimeFrame {
                    anonymous: false,
                    span,
                    member: member.clone(),
                    source: self.source.clone(),
                });
                error.span = Some(ty.span);
            }
        }
    }

    fn compile_type(&mut self, ty: &crate::syntax::Type) -> Result<TypeCheck, RuntimeError> {
        self.compile_type_at(
            ty,
            self.type_scopes.len(),
            &mut BTreeSet::new(),
            &self.active_type_parameters.clone(),
        )
        .map_err(|mut error| {
            if !error.frames.is_empty() {
                let span = if error.message
                    == "`Reference` referent type argument may not include type constraints."
                {
                    match &ty.kind {
                        crate::syntax::TypeKind::Named {
                            path,
                            name_spans,
                            arguments,
                        } if path.len() == 1
                            && !arguments.iter().any(authored_type_constraints) =>
                        {
                            name_spans[0]
                        }
                        _ => ty.span,
                    }
                } else {
                    ty.span
                };
                error.frames.push(RuntimeFrame {
                    anonymous: false,
                    span,
                    member: "".into(),
                    source: self.source.clone(),
                });
            }
            error.at(ty.span)
        })
    }

    /// Alias expansion retains the source section of the instantiated type node.
    /// Type parameters inherit the actual argument's source section.
    fn type_source_span(&self, ty: &crate::syntax::Type) -> Span {
        self.type_source_span_at(ty, &self.parameter_spans, &mut BTreeSet::new())
    }

    // Union labels use the actual node's source, preserving nullable wrappers
    // and alias use sites while forwarding already-bound type parameters.
    fn type_label_span(&self, ty: &crate::syntax::Type) -> Span {
        if let crate::syntax::TypeKind::Named {
            path, arguments, ..
        } = &ty.kind
            && path.len() == 1
            && arguments.is_empty()
            && let Some(span) = self.parameter_label_spans.get(&path[0])
        {
            return *span;
        }
        ty.unparenthesized_span.unwrap_or(ty.span)
    }

    fn type_argument_sources(&self) -> BTreeMap<PklString, TypeArgumentSource> {
        self.argument_spans
            .iter()
            .map(|(name, span)| {
                (
                    name.clone(),
                    TypeArgumentSource {
                        span: *span,
                        text: self
                            .resolved
                            .module
                            .source
                            .slice(*span)
                            .expect("type source span")
                            .to_pkl_string()
                            .into(),
                    },
                )
            })
            .collect()
    }

    fn type_source_span_at(
        &self,
        ty: &crate::syntax::Type,
        parameters: &BTreeMap<PklString, Span>,
        aliases: &mut BTreeSet<Span>,
    ) -> Span {
        self.type_source_span_at_depth(ty, parameters, aliases, 0)
    }

    fn type_source_span_at_depth(
        &self,
        ty: &crate::syntax::Type,
        parameters: &BTreeMap<PklString, Span>,
        aliases: &mut BTreeSet<Span>,
        depth: usize,
    ) -> Span {
        use crate::syntax::{ExprKind, TypeKind};
        if depth >= MAX_TYPE_COMPILE_DEPTH {
            return ty.unparenthesized_span.unwrap_or(ty.span);
        }
        match &ty.kind {
            TypeKind::Nullable(inner) => {
                self.type_source_span_at_depth(inner, parameters, aliases, depth + 1)
            }
            // ParenthesizedType resolves to its inner Java type node. Alias
            // use-site labels remain distinct from expanded failure spans.
            TypeKind::Union { .. } => ty.unparenthesized_span.unwrap_or(ty.span),
            TypeKind::Named {
                path, arguments, ..
            } if path.len() == 1 => {
                if let Some(span) = parameters.get(&path[0]).filter(|_| arguments.is_empty()) {
                    return *span;
                }
                if let Some((member, _)) = self.find_type(&path[0], self.type_scopes.len())
                    && let ExprKind::TypeAlias {
                        type_parameters,
                        ty: aliased,
                        ..
                    } = &member.expr.kind
                {
                    let substitutions = type_parameters
                        .iter()
                        .zip(arguments)
                        .map(|(parameter, argument)| {
                            (
                                parameter.name.clone(),
                                self.type_source_span_at_depth(
                                    argument,
                                    parameters,
                                    aliases,
                                    depth + 1,
                                ),
                            )
                        })
                        .collect();
                    if !aliases.insert(member.expr.span) {
                        return ty.span;
                    }
                    let span =
                        self.type_source_span_at_depth(aliased, &substitutions, aliases, depth + 1);
                    aliases.remove(&member.expr.span);
                    return span;
                }
                ty.unparenthesized_span.unwrap_or(ty.span)
            }
            _ => ty.unparenthesized_span.unwrap_or(ty.span),
        }
    }

    fn type_source_section(&self, span: Span) -> crate::type_source::TypeSourceSection {
        let owner = match &self.source {
            Some(source) => crate::type_source::TypeSourceOwner::External(source.clone()),
            None => {
                crate::type_source::TypeSourceOwner::Primary(self.resolved.module.source.clone())
            }
        };
        crate::type_source::TypeSourceSection::new(owner, span)
    }

    fn compile_type_at(
        &mut self,
        ty: &crate::syntax::Type,
        limit: usize,
        aliases: &mut BTreeSet<Span>,
        parameters: &BTreeMap<PklString, TypeCheck>,
    ) -> Result<TypeCheck, RuntimeError> {
        if !self.precompiled_fallback_args.is_empty()
            && let Some(pos) = self
                .precompiled_fallback_args
                .iter()
                .position(|(span, _)| *span == ty.span)
        {
            return Ok(self.precompiled_fallback_args.swap_remove(pos).1);
        }
        if self.type_compile_depth >= MAX_TYPE_COMPILE_DEPTH {
            return Err(RuntimeError::new(
                ErrorKind::Type,
                "Type expression exceeds maximum nesting depth.",
            ));
        }
        self.type_compile_nodes = self.type_compile_nodes.saturating_add(1);
        if self.type_compile_nodes > MAX_TYPE_COMPILE_NODES {
            return Err(RuntimeError::new(
                ErrorKind::Type,
                "Type expression expansion exceeds maximum complexity budget.",
            ));
        }
        self.type_compile_depth += 1;
        let compiled = self.compile_type_at_unlocated(ty, limit, aliases, parameters);
        self.type_compile_depth -= 1;
        let check = compiled?;
        if matches!(&ty.kind, crate::syntax::TypeKind::Named { path, arguments, .. }
            if path.len() == 1 && arguments.is_empty() && parameters.contains_key(&path[0]))
        {
            return Ok(check);
        }
        let section = self.type_source_section(ty.unparenthesized_span.unwrap_or(ty.span));
        Ok(check.with_optional_source_section(Some(section)))
    }

    fn compile_type_at_unlocated(
        &mut self,
        ty: &crate::syntax::Type,
        limit: usize,
        aliases: &mut BTreeSet<Span>,
        parameters: &BTreeMap<PklString, TypeCheck>,
    ) -> Result<TypeCheck, RuntimeError> {
        use crate::syntax::{ExprKind, TypeKind};
        if self.runtime_type_owner
            && self.runtime_type_fallback != Some(ty.span)
            && let TypeKind::Named {
                path, arguments, ..
            } = &ty.kind
            && path.len() == 1
            && !parameters.contains_key(&path[0])
            && !(arguments.is_empty()
                && self
                    .method_type_parameters
                    .iter()
                    .rev()
                    .any(|scope| scope.contains_key(&path[0])))
        {
            let actuals = arguments
                .iter()
                .map(|argument| self.compile_type_at(argument, limit, aliases, parameters))
                .collect::<Result<Vec<_>, _>>()?;
            let fallback = if !matches!(
                path[0].as_str(),
                Some(
                    "DataSizeUnit"
                        | "DurationUnit"
                        | "Charset"
                        | "Comparable"
                        | "Char"
                        | "Uri"
                        | "Mixin"
                )
            ) && path[0]
                .as_str()
                .is_some_and(crate::diagnostic_names::is_base_property)
            {
                let previous = self.runtime_type_fallback.replace(ty.span);
                let prev_args = if !arguments.is_empty() {
                    Some(std::mem::replace(
                        &mut self.precompiled_fallback_args,
                        arguments
                            .iter()
                            .zip(actuals.iter().cloned())
                            .map(|(arg, compiled)| (arg.span, compiled))
                            .collect(),
                    ))
                } else {
                    None
                };
                let result = self.compile_type_at(ty, limit, aliases, parameters);
                if let Some(prev_args) = prev_args {
                    self.precompiled_fallback_args = prev_args;
                }
                self.runtime_type_fallback = previous;
                Some(result)
            } else {
                None
            };
            let result = self.declared_type(ty, actuals)?;
            if let TypeCheck::Declared { recipe, .. } = &result {
                self.program.type_recipes[*recipe].builtin = fallback;
            }
            return Ok(result);
        }
        Ok(match &ty.kind {
            TypeKind::Unknown => TypeCheck::Unknown,
            TypeKind::Nothing => TypeCheck::Nothing,
            TypeKind::Module => self.module_type(ty.span)?,
            TypeKind::This => self.this_type(ty.span)?,
            TypeKind::Function {
                parameters: args,
                return_type,
            } => TypeCheck::Function {
                parameters: Some(
                    args.iter()
                        .map(|ty| self.compile_type_at(ty, limit, aliases, parameters))
                        .collect::<Result<_, _>>()?,
                ),
                result: Box::new(self.compile_type_at(return_type, limit, aliases, parameters)?),
                syntax: true,
                parameterized: true,
            },
            TypeKind::String(value) => TypeCheck::StringLiteral(value.clone()),
            TypeKind::Nullable(inner) => TypeCheck::Nullable(Box::new(
                self.compile_type_at(inner, limit, aliases, parameters)?,
            )),
            TypeKind::Constrained { base, constraints } => {
                let base_check = self.compile_type_at(base, limit, aliases, parameters)?;
                let mut compiled = Vec::new();
                for expression in constraints {
                    let source: crate::source::SourceText = self
                        .resolved
                        .module
                        .source
                        .slice(expression.span)
                        .expect("constraint source span")
                        .to_pkl_string()
                        .into();
                    let expression = expression.unparenthesized();
                    if let Some(&block) = self.active_constraints.get(&expression.span) {
                        compiled.push(ConstraintCode {
                            section: Some(self.type_source_section(expression.span)),
                            block,
                            arguments: parameters.clone(),
                            argument_sources: self.type_argument_sources(),
                            span: expression.span,
                            module_environment: self.constraint_module,
                            source,
                        });
                        continue;
                    }
                    let block = self.block(Code::default(), Some(expression.span))?;
                    self.active_constraints.insert(expression.span, block);
                    // Compile one finite template. Recursive uses retain substitutions
                    // instead of expanding an unbounded family of specialized bodies.
                    let symbolic = parameters
                        .keys()
                        .map(|name| {
                            (
                                name.clone(),
                                TypeCheck::Parameter {
                                    block,
                                    name: name.clone(),
                                },
                            )
                        })
                        .collect();
                    let previous = std::mem::replace(&mut self.active_type_parameters, symbolic);
                    let previous_constructor_binding =
                        std::mem::replace(&mut self.constructor_parameters_bound, true);
                    let mut code = Code::default();
                    // CustomThisScope interrupts consecutive let qualification.
                    let enclosing_lets = std::mem::take(&mut self.let_members);
                    // Types inside a constraint retain the declaration's lexical scope,
                    // including when its alias is instantiated inside another owner.
                    let inner_scopes = self.type_scopes.split_off(limit);
                    let result = self.expression(expression, &mut code);
                    self.type_scopes.extend(inner_scopes);
                    self.let_members = enclosing_lets;
                    self.active_type_parameters = previous;
                    self.constructor_parameters_bound = previous_constructor_binding;
                    self.active_constraints.remove(&expression.span);
                    result?;
                    let writes_slots = code.let_scopes.iter().any(|scope| scope.writes_slot);
                    // Apple Pkl 0.33.0 (#1857): AstBuilder.visitConstrainedType only wraps
                    // slot-writing constraints in ExecuteCustomThisWithRootNode when inside
                    // a typealias (`needsFrameSlots && symbolTable.isInTypeAliasScope`).
                    let separate_root = writes_slots && self.constraint_module;
                    code.push(Instruction::Return);
                    self.program.blocks[block] = code.instructions;
                    let metadata = &mut self.program.metadata[block];
                    metadata.spans = code.spans;
                    metadata.inferred_entry_parent_spans = code.inferred_entry_parent_spans;
                    metadata.let_scopes = code.let_scopes;
                    metadata.amendment_parent_scopes = code.amendment_parent_scopes;
                    metadata.type_casts = code.type_casts;
                    metadata.method_arities = code.method_arities;
                    metadata.call_comparison_lhs = code.call_comparison_lhs;
                    metadata.constraint_root = separate_root.then_some(expression.span);
                    metadata.inline_constraint = !separate_root;
                    let mut origin = vec![RuntimeFrame {
                        anonymous: false,
                        span: ty.span,
                        member: self.member.clone(),
                        source: self.source.clone(),
                    }];
                    origin.extend(self.alias_frames.iter().rev().cloned());
                    self.constraint_origins
                        .insert(block, (origin, self.alias_frames.clone()));
                    let target = if separate_root {
                        *self
                            .shared_constraint_roots
                            .entry(expression.span)
                            .or_insert(block)
                    } else {
                        block
                    };
                    compiled.push(ConstraintCode {
                        section: Some(self.type_source_section(expression.span)),
                        block: target,
                        arguments: parameters.clone(),
                        argument_sources: self.type_argument_sources(),
                        span: expression.span,
                        module_environment: self.constraint_module,
                        source,
                    });
                }
                TypeCheck::Constrained {
                    base: Box::new(base_check),
                    base_span: self.type_source_span(base),
                    constraints: compiled,
                }
            }
            TypeKind::Union { types, default } => TypeCheck::Union {
                string_literals: types
                    .iter()
                    .all(|ty| !ty.parenthesized && matches!(ty.kind, TypeKind::String(_))),
                spans: types.iter().map(|ty| self.type_source_span(ty)).collect(),
                // Alternatives retain their use-site labels even when checking an
                // alias expands to a different source section. Type parameters
                // alone inherit the actual argument's source section.
                labels: types.iter().map(|ty| self.type_label_span(ty)).collect(),
                types: types
                    .iter()
                    .map(|ty| self.compile_type_at(ty, limit, aliases, parameters))
                    .collect::<Result<_, _>>()?,
                default: *default,
            },
            TypeKind::Named {
                path, arguments, ..
            } if path.len() == 2 => {
                let actuals = arguments
                    .iter()
                    .map(|argument| {
                        let mut argument_aliases = aliases.clone();
                        self.compile_type_at(argument, limit, &mut argument_aliases, parameters)
                            .or_else(|error| self.deferred_type_error(error, argument.span))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let reference = self.compile_reference_type(ty, &actuals);
                let declared = self.declared_type(ty, actuals)?;
                let TypeCheck::Declared { recipe, arguments } = declared else {
                    unreachable!()
                };
                let mut specialized = self.program.type_recipes[recipe].clone();
                specialized.reference = Some(reference);
                let recipe = self.program.type_recipes.try_push(specialized)?;
                TypeCheck::Declared { recipe, arguments }
            }

            TypeKind::Named {
                path,
                arguments,
                name_spans,
            } if path.len() == 1 => {
                if let Some(parameter) = parameters.get(&path[0]).filter(|_| arguments.is_empty()) {
                    parameter.clone()
                } else if arguments.is_empty()
                    && let Some(&(block, index)) = self
                        .method_type_parameters
                        .iter()
                        .rev()
                        .find_map(|scope| scope.get(&path[0]))
                {
                    TypeCheck::MethodParameter {
                        block,
                        index,
                        name: path[0].clone(),
                        span: ty.unparenthesized_span.unwrap_or(ty.span),
                    }
                } else if let Some((member, index)) = self.find_type(&path[0], limit) {
                    match &member.expr.kind {
                        ExprKind::Import { .. } => {
                            let actuals = arguments
                                .iter()
                                .map(|argument| {
                                    self.compile_type_at(argument, limit, aliases, parameters)
                                })
                                .collect::<Result<Vec<_>, _>>()?;
                            self.declared_type(ty, actuals)?
                        }
                        ExprKind::Class { .. } => {
                            if !arguments.is_empty() {
                                return Err(RuntimeError::new(
                                    ErrorKind::Type,
                                    expected_type_arguments_msg(0, arguments.len()),
                                ));
                            }
                            let module = self
                                .source
                                .as_ref()
                                .map(|source| source.module_name.clone())
                                .or_else(|| {
                                    self.resolved
                                        .module
                                        .declaration
                                        .as_ref()
                                        .and_then(|declaration| declaration.name.as_ref())
                                        .map(|parts| PklString::join(parts, "."))
                                });
                            classes::specialized_type(module.as_ref(), &member.name).unwrap_or_else(
                                || TypeCheck::Class {
                                    module,
                                    id: self.declaration_base + member.expr.span.start,
                                    name: member.name.clone(),
                                },
                            )
                        }
                        ExprKind::TypeAlias {
                            type_parameters,
                            ty: aliased,
                            ..
                        } => {
                            if !arguments.is_empty() && type_parameters.len() != arguments.len() {
                                return Err(RuntimeError::new(
                                    ErrorKind::Type,
                                    expected_type_arguments_msg(
                                        type_parameters.len(),
                                        arguments.len(),
                                    ),
                                ));
                            }
                            let cacheable_zero_arg = arguments.is_empty()
                                && type_parameters.is_empty()
                                && !self.runtime_type_owner;
                            if cacheable_zero_arg
                                && !aliases.contains(&member.expr.span)
                                && let Some((cached, delta)) =
                                    self.zero_arg_alias_cache.get(&member.expr.span)
                            {
                                self.type_compile_nodes =
                                    self.type_compile_nodes.saturating_add(*delta);
                                if self.type_compile_nodes > MAX_TYPE_COMPILE_NODES {
                                    return Err(RuntimeError::new(
                                        ErrorKind::Type,
                                        "Type expression expansion exceeds maximum complexity budget.",
                                    ));
                                }
                                return Ok(TypeCheck::NamedAlias {
                                    declaration: self.declaration_base + member.expr.span.start,
                                    name: self
                                        .resolved
                                        .module
                                        .source
                                        .entire()
                                        .range(member.name_span.start..member.name_span.end)
                                        .to_pkl_string(),
                                    arguments: Vec::new(),
                                    default_origin: None,
                                    expanded: Box::new(TypeCheck::Alias(Box::new(cached.clone()))),
                                });
                            }
                            let nodes_before = self.type_compile_nodes;
                            // Resolve actual arguments at the use site before entering the alias's lexical scope.
                            let actual = arguments
                                .iter()
                                .map(|argument| {
                                    self.compile_type_at(argument, limit, aliases, parameters)
                                })
                                .collect::<Result<Vec<_>, _>>()?;
                            let metadata_arguments = actual.clone();
                            let actual = if actual.is_empty() {
                                vec![TypeCheck::Unknown; type_parameters.len()]
                            } else {
                                actual
                            };
                            let substitutions = type_parameters
                                .iter()
                                .zip(actual)
                                .map(|(parameter, actual)| (parameter.name.clone(), actual))
                                .collect();
                            if !aliases.insert(member.expr.span) {
                                return Err(RuntimeError::new(
                                    ErrorKind::Cycle,
                                    "Type alias definitions must not be cyclic.",
                                )
                                .at(ty.span));
                            }
                            let spans = type_parameters
                                .iter()
                                .zip(arguments)
                                .map(|(parameter, argument)| {
                                    (parameter.name.clone(), self.type_source_span(argument))
                                })
                                .collect();
                            let label_spans = type_parameters
                                .iter()
                                .zip(arguments)
                                .map(|(parameter, argument)| {
                                    (parameter.name.clone(), self.type_label_span(argument))
                                })
                                .collect();
                            let previous_spans =
                                std::mem::replace(&mut self.parameter_spans, spans);
                            let previous_label_spans =
                                std::mem::replace(&mut self.parameter_label_spans, label_spans);
                            let argument_spans = type_parameters
                                .iter()
                                .zip(arguments)
                                .map(|(parameter, argument)| {
                                    let span = match &argument.kind {
                                        TypeKind::Named {
                                            path, arguments, ..
                                        } if path.len() == 1
                                            && arguments.is_empty()
                                            && parameters.contains_key(&path[0]) =>
                                        {
                                            self.argument_spans
                                                .get(&path[0])
                                                .copied()
                                                .unwrap_or(argument.span)
                                        }
                                        _ => argument.span,
                                    };
                                    (parameter.name.clone(), span)
                                })
                                .collect();
                            let previous_argument_spans =
                                std::mem::replace(&mut self.argument_spans, argument_spans);
                            let previous_module =
                                std::mem::replace(&mut self.constraint_module, true);
                            let alias_owner: PklString = format!(
                                "#{}",
                                crate::diagnostic_names::quote_identifier(&member.name)
                            )
                            .into();
                            let previous_member =
                                std::mem::replace(&mut self.member, alias_owner.clone());
                            self.alias_frames.push(RuntimeFrame {
                                anonymous: false,
                                span: ty.span,
                                member: previous_member.clone(),
                                source: self.source.clone(),
                            });
                            let previous_method_type_parameters =
                                std::mem::take(&mut self.method_type_parameters);
                            let reference_start = self.program.type_recipes.next_id();
                            let result = self
                                .compile_type_at(aliased, index + 1, aliases, &substitutions)
                                .map_err(|mut error| {
                                    error.frames.push(RuntimeFrame {
                                        anonymous: false,
                                        span: aliased.span,
                                        member: alias_owner.clone(),
                                        source: self.source.clone(),
                                    });
                                    error
                                });
                            self.method_type_parameters = previous_method_type_parameters;
                            for recipe in self.program.type_recipes.iter_from_mut(reference_start) {
                                if let Some(Err(error)) = &mut recipe.reference {
                                    error.frames.push(RuntimeFrame {
                                        anonymous: false,
                                        span: aliased.span,
                                        member: alias_owner.clone(),
                                        source: self.source.clone(),
                                    });
                                }
                            }
                            self.alias_frames.pop();
                            self.constraint_module = previous_module;
                            self.member = previous_member;
                            self.parameter_spans = previous_spans;
                            self.parameter_label_spans = previous_label_spans;
                            self.argument_spans = previous_argument_spans;
                            let result = result?;
                            aliases.remove(&member.expr.span);
                            if cacheable_zero_arg
                                && !result.has_declared()
                                && !type_has_constraints(&result)
                            {
                                let delta = self.type_compile_nodes.saturating_sub(nodes_before);
                                self.zero_arg_alias_cache
                                    .insert(member.expr.span, (result.clone(), delta));
                            }
                            TypeCheck::NamedAlias {
                                declaration: self.declaration_base + member.expr.span.start,
                                name: self
                                    .resolved
                                    .module
                                    .source
                                    .entire()
                                    .range(member.name_span.start..member.name_span.end)
                                    .to_pkl_string(),
                                arguments: metadata_arguments,
                                default_origin: None,
                                expanded: Box::new(if arguments.is_empty() {
                                    TypeCheck::Alias(Box::new(result))
                                } else {
                                    TypeCheck::GenericAlias(Box::new(result))
                                }),
                            }
                        }
                        _ => {
                            return Err(RuntimeError::new(
                                ErrorKind::Type,
                                format!("Expected `{}` to be a type, but it is not.", path[0]),
                            )
                            .at(name_spans[0]));
                        }
                    }
                } else {
                    // User declarations were resolved above. The remaining
                    // candidates are scalar builtin identifiers; raw names
                    // retain their exact units in the ordinary missing-type error.
                    let Some(builtin_name) = path[0].as_str() else {
                        return Err(RuntimeError::new(
                            ErrorKind::MissingType,
                            PklString::from("Cannot find type `")
                                .concat(&path[0])
                                .concat(&"`.".into()),
                        )
                        .at(ty.span));
                    };
                    if path[0] == "Mixin" {
                        // Java resolves type arguments before alias arity validation.
                        let actuals = arguments
                            .iter()
                            .map(|argument| {
                                self.compile_type_at(argument, limit, aliases, parameters)
                            })
                            .collect::<Result<Vec<_>, _>>()?;
                        return self.declared_type(ty, actuals);
                    }
                    if path[0] == "Pair" {
                        if !arguments.is_empty() && arguments.len() != 2 {
                            return Err(RuntimeError::new(
                                ErrorKind::Type,
                                expected_type_arguments_msg(2, arguments.len()),
                            ));
                        }
                        let arguments = arguments
                            .iter()
                            .map(|argument| {
                                Ok((
                                    self.compile_type_at(argument, limit, aliases, parameters)?,
                                    self.type_source_span(argument),
                                ))
                            })
                            .collect::<Result<Vec<_>, RuntimeError>>()?;
                        return Ok(TypeCheck::Pair { arguments });
                    }
                    if path[0] == "VarArgs" && !arguments.is_empty() {
                        if arguments.len() != 1 {
                            return Err(RuntimeError::new(
                                ErrorKind::Type,
                                expected_type_arguments_msg(1, arguments.len()),
                            ));
                        }
                        return Ok(TypeCheck::VarArgs {
                            element: Box::new(self.compile_type_at(
                                &arguments[0],
                                limit,
                                aliases,
                                parameters,
                            )?),
                            span: self.type_source_span(ty),
                        });
                    }
                    if path[0] == "Class" {
                        if arguments.len() > 1 {
                            return Err(RuntimeError::new(
                                ErrorKind::Type,
                                expected_type_arguments_msg(1, arguments.len()),
                            ));
                        }
                        if let Some(argument) = arguments.first() {
                            return Ok(TypeCheck::ClassType(Box::new(
                                self.compile_type_at(argument, limit, aliases, parameters)?,
                            )));
                        }
                        return Ok(TypeCheck::MetaClass("Class".into()));
                    }
                    if path[0] == "Function"
                        || builtin_name
                            .strip_prefix("Function")
                            .is_some_and(|n| matches!(n, "0" | "1" | "2" | "3" | "4" | "5"))
                    {
                        let arity = builtin_name
                            .strip_prefix("Function")
                            .and_then(|n| n.parse::<usize>().ok());
                        let expected = arity.map_or(1, |n| n + 1);
                        if !arguments.is_empty() && arguments.len() != expected {
                            return Err(RuntimeError::new(
                                ErrorKind::Type,
                                expected_type_arguments_msg(expected, arguments.len()),
                            ));
                        }
                        let parameterized = !arguments.is_empty();
                        let mut args = if arguments.is_empty() {
                            vec![TypeCheck::Unknown; expected]
                        } else {
                            arguments
                                .iter()
                                .map(|ty| self.compile_type_at(ty, limit, aliases, parameters))
                                .collect::<Result<Vec<_>, _>>()?
                        };
                        let result = Box::new(args.pop().expect("return type"));
                        return Ok(TypeCheck::Function {
                            parameters: arity.map(|_| args),
                            result,
                            syntax: false,
                            parameterized,
                        });
                    }
                    if path[0] == "Collection" {
                        if arguments.len() > 1 {
                            return Err(RuntimeError::new(
                                ErrorKind::Type,
                                expected_type_arguments_msg(1, arguments.len()),
                            ));
                        }
                        let arguments = arguments
                            .iter()
                            .map(|argument| {
                                Ok((
                                    self.compile_type_at(argument, limit, aliases, parameters)?,
                                    self.type_source_span(argument),
                                ))
                            })
                            .collect::<Result<_, RuntimeError>>()?;
                        return Ok(TypeCheck::CollectionBase { arguments });
                    }
                    if !arguments.is_empty() {
                        if matches!(
                            builtin_name,
                            "Comparable"
                                | "Char"
                                | "Uri"
                                | "DataSizeUnit"
                                | "DurationUnit"
                                | "Charset"
                        ) {
                            let actuals = arguments
                                .iter()
                                .map(|argument| {
                                    self.compile_type_at(argument, limit, aliases, parameters)
                                })
                                .collect::<Result<Vec<_>, _>>()?;
                            return self.declared_type(ty, actuals);
                        }
                        let kind = match builtin_name {
                            "Listing" => crate::heap::CollectionKind::Listing,
                            "Mapping" => crate::heap::CollectionKind::Mapping,
                            "List" => crate::heap::CollectionKind::List,
                            "Map" => crate::heap::CollectionKind::Map,
                            "Set" => crate::heap::CollectionKind::Set,
                            _ if crate::diagnostic_names::is_base_property(builtin_name) => {
                                return Err(unsupported_type("generic builtin types"));
                            }
                            _ => {
                                return Err(RuntimeError::new(
                                    ErrorKind::MissingType,
                                    format!("Cannot find type `{}`.", path[0]),
                                )
                                .at(name_spans[0]));
                            }
                        };
                        let arity = if matches!(
                            kind,
                            crate::heap::CollectionKind::Mapping | crate::heap::CollectionKind::Map
                        ) {
                            2
                        } else {
                            1
                        };
                        if arguments.len() != arity {
                            return Err(RuntimeError::new(
                                ErrorKind::Type,
                                expected_type_arguments_msg(arity, arguments.len()),
                            ));
                        }
                        let arguments = arguments
                            .iter()
                            .map(|argument| {
                                Ok((
                                    self.compile_type_at(argument, limit, aliases, parameters)?,
                                    self.type_source_span(argument),
                                ))
                            })
                            .collect::<Result<Vec<_>, RuntimeError>>()?;
                        return Ok(TypeCheck::ParameterizedCollection { kind, arguments });
                    }
                    match builtin_name {
                        name if classes::named_type(name).is_some() => {
                            classes::named_type(name).expect("builtin nominal type")
                        }
                        name if builtins::id(name).is_some() => TypeCheck::Class {
                            module: None,
                            id: builtins::id(name).expect("annotation class"),
                            name: PklString::from(name),
                        },
                        "Class" | "TypeAlias" => TypeCheck::MetaClass(builtin_name.into()),
                        "Any" => TypeCheck::Any,
                        "NonNull" => TypeCheck::NonNull,
                        "Null" => TypeCheck::Null,
                        "Boolean" => TypeCheck::Boolean,
                        "Int" => TypeCheck::Int,
                        "Float" => TypeCheck::Float,
                        "Duration" => TypeCheck::Duration,
                        "DataSizeUnit" | "DurationUnit" | "Charset" | "Comparable" | "Char"
                        | "Uri" => {
                            let actuals = arguments
                                .iter()
                                .map(|argument| {
                                    self.compile_type_at(argument, limit, aliases, parameters)
                                })
                                .collect::<Result<Vec<_>, _>>()?;
                            self.declared_type(ty, actuals)?
                        }
                        "Number" => TypeCheck::Number,
                        "String" => TypeCheck::String,
                        "Bytes" => TypeCheck::Bytes,
                        name @ ("Int8" | "Int16" | "Int32" | "UInt8" | "UInt16" | "UInt32"
                        | "UInt") => {
                            let (min, max) = match name {
                                "Int8" => (i8::MIN as i64, i8::MAX as i64),
                                "Int16" => (i16::MIN as i64, i16::MAX as i64),
                                "Int32" => (i32::MIN as i64, i32::MAX as i64),
                                "UInt8" => (0, u8::MAX as i64),
                                "UInt16" => (0, u16::MAX as i64),
                                "UInt32" => (0, u32::MAX as i64),
                                _ => (0, i64::MAX),
                            };
                            TypeCheck::IntegerAlias {
                                name: PklString::from(name),
                                min,
                                max,
                            }
                        }
                        "Dynamic" => TypeCheck::Collection(crate::heap::CollectionKind::Dynamic),
                        "Listing" => TypeCheck::Collection(crate::heap::CollectionKind::Listing),
                        "Mapping" => TypeCheck::Collection(crate::heap::CollectionKind::Mapping),
                        "List" => TypeCheck::Collection(crate::heap::CollectionKind::List),
                        "Map" => TypeCheck::Collection(crate::heap::CollectionKind::Map),
                        "Set" => TypeCheck::Collection(crate::heap::CollectionKind::Set),
                        _ if crate::diagnostic_names::is_base_property(builtin_name) => {
                            return Err(unsupported_type(&format!("type {}", path[0])));
                        }
                        _ => {
                            return Err(RuntimeError::new(
                                ErrorKind::MissingType,
                                format!("Cannot find type `{}`.", path[0]),
                            )
                            .at(ty.span));
                        }
                    }
                }
            }
            _ => return Err(unsupported_type("this composite type")),
        })
    }

    fn class_expression(
        &mut self,
        ty: &crate::syntax::Type,
        output: &mut Code,
        limit: usize,
        aliases: &mut BTreeSet<Span>,
    ) -> Result<(), RuntimeError> {
        self.initialize_type_resolution(ty, output);
        let check = self
            .compile_type_at(ty, limit, aliases, &BTreeMap::new())
            .map_err(|error| error.at(ty.span))?;
        let span = ty.unparenthesized_span.unwrap_or(ty.span);
        let label = self
            .resolved
            .module
            .source
            .slice(span)
            .expect("authored supertype span")
            .to_pkl_string();
        if check.has_declared() {
            output.push_at(
                Instruction::ResolvedSupertype {
                    ty: Box::new(check),
                    label,
                },
                span,
            );
            return Ok(());
        }
        if classes::BuiltinClass::from_type(&check).is_none()
            && !matches!(check.unaliased(), TypeCheck::Class { .. })
        {
            // Keep this failure inside the lazy class body, at the superclass
            // use site rather than an alias declaration or annotation context.
            output.push_at(
                Instruction::Fail(Box::new(invalid_supertype(&label).at(span))),
                span,
            );
            return Ok(());
        }
        self.class_value(&check, output, span)
    }

    fn class_value(
        &self,
        check: &TypeCheck,
        output: &mut Code,
        span: Span,
    ) -> Result<(), RuntimeError> {
        if check.has_declared() {
            output.push_at(Instruction::ResolvedClass(Box::new(check.clone())), span);
            return Ok(());
        }
        if classes::BuiltinClass::from_type(check).is_some() {
            output.push_at(Instruction::BuiltinClass(Box::new(check.clone())), span);
            return Ok(());
        }
        let TypeCheck::Class { id, .. } = check.unaliased() else {
            return Err(RuntimeError::new(ErrorKind::Type, "Expected a class type."));
        };
        for (index, members) in self.type_scopes.iter().enumerate().rev() {
            if let Some(member) = members
                .iter()
                .find(|member| self.declaration_base + member.expr_span.start == *id)
            {
                output.push_at(
                    Instruction::GetProperty {
                        name: member.name.clone(),
                        owner_depth: self.type_scopes.len() - 1 - index,
                        local: member.local,
                    },
                    span,
                );
                return Ok(());
            }
        }
        Err(invalid(
            "class declaration is outside the compiled lexical scopes",
        ))
    }

    fn default_property(
        &mut self,
        member: &crate::syntax::Member,
        output: &mut Code,
    ) -> Result<(), RuntimeError> {
        if let Some(ty) = &member.ty {
            let check = self.compile_type(ty)?;
            let origin = RuntimeFrame {
                anonymous: false,
                source: self.source.clone(),
                span: self.type_source_span(ty),
                member: self.member.concat(&".default".into()),
            };
            if self.default_type_with_origin(&check, output, ty.span, Some(&origin))? {
                return Ok(());
            }
        }
        output.push_at(
            Instruction::Undefined(member.name.clone()),
            member.name_span,
        );
        Ok(())
    }

    fn default_type_with_origin(
        &mut self,
        check: &TypeCheck,
        output: &mut Code,
        span: Span,
        origin: Option<&RuntimeFrame>,
    ) -> Result<bool, RuntimeError> {
        if self.type_compile_depth >= MAX_TYPE_COMPILE_DEPTH {
            return Err(RuntimeError::new(
                ErrorKind::Type,
                "Type default expression exceeds maximum nesting depth.",
            ));
        }
        self.type_compile_depth += 1;
        let res = self.default_type_with_origin_inner(check, output, span, origin);
        self.type_compile_depth -= 1;
        res
    }

    fn default_type_with_origin_inner(
        &mut self,
        check: &TypeCheck,
        output: &mut Code,
        span: Span,
        origin: Option<&RuntimeFrame>,
    ) -> Result<bool, RuntimeError> {
        if check.has_declared() {
            output.push_at(
                Instruction::ResolvedDefault {
                    ty: Box::new(check.clone()),
                    origin: origin.cloned().map(Box::new),
                },
                span,
            );
            return Ok(true);
        }
        match check.resolved() {
            TypeCheck::VarArgs { .. } => output.push_at(
                Instruction::ResolvedDefault {
                    ty: Box::new(check.clone()),
                    origin: origin.cloned().map(Box::new),
                },
                span,
            ),
            TypeCheck::Null => output.push_at(Instruction::Constant(Value::Null), span),
            TypeCheck::Nullable(inner) => {
                let defined = self.default_type_with_origin(inner, output, span, origin)?;
                output.push_at(Instruction::WrapNullableDefault { defined }, span);
            }
            TypeCheck::StringLiteral(value) => {
                output.push_at(Instruction::Constant(Value::String(value.clone())), span)
            }
            TypeCheck::Union {
                types,
                default: Some(index),
                ..
            } => return self.default_type_with_origin(&types[*index], output, span, origin),
            TypeCheck::Constrained { base, .. } => {
                return self.default_type_with_origin(base, output, span, origin);
            }
            TypeCheck::NamedAlias { declaration, .. }
                if amendment::is_base_mixin_alias(
                    *declaration,
                    self.program.base_mixin_declaration,
                ) =>
            {
                output.push_at(
                    Instruction::GenericConstructorParent {
                        cache: !check.contains_parameter() && !check.contains_method_parameter(),
                        ty: Box::new(check.clone()),
                        source: Box::new(TypeArgumentSource {
                            span,
                            text: "Mixin".into(),
                        }),
                    },
                    span,
                );
            }
            TypeCheck::Alias(inner)
            | TypeCheck::GenericAlias(inner)
            | TypeCheck::NamedAlias {
                expanded: inner, ..
            } => {
                return self.default_type_with_origin(inner, output, span, origin);
            }
            TypeCheck::CollectionBase { .. } => {
                output.push_at(Instruction::MakeList { length: 0 }, span);
            }
            TypeCheck::Collection(kind) | TypeCheck::ParameterizedCollection { kind, .. } => {
                if *kind == crate::heap::CollectionKind::List {
                    output.push_at(Instruction::MakeList { length: 0 }, span);
                } else {
                    output.push(Instruction::BeginCollection {
                        kind: *kind,
                        has_parent: false,
                        specialized: true,
                    });
                    if let TypeCheck::ParameterizedCollection { arguments, .. } = check.resolved()
                        && !matches!(
                            kind,
                            crate::heap::CollectionKind::Map | crate::heap::CollectionKind::Set
                        )
                    {
                        let (ty, span) = arguments.last().expect("collection value type");
                        if ty.default_depends_on_parameters() {
                            output.push_at(
                                Instruction::SetCollectionTypeDefault {
                                    ty: Box::new(ty.clone()),
                                    origin: origin.cloned().map(Box::new),
                                },
                                *span,
                            );
                        } else if !matches!(ty.resolved(), TypeCheck::Unknown) {
                            let defined =
                                self.default_type_with_origin(ty, output, *span, origin)?;
                            output.push(Instruction::SetCollectionDefault {
                                defined,
                                origin: origin.cloned().map(Box::new),
                            });
                        }
                    }
                    output.push(Instruction::EndCollection);
                }
            }
            TypeCheck::Class { id, .. } => {
                if matches!(
                    classes::BuiltinClass::from_type(check),
                    Some(classes::BuiltinClass::DataSize | classes::BuiltinClass::IntSeq)
                ) {
                    return Ok(false);
                }
                if self.type_scopes.iter().flatten().any(|member| {
                    self.declaration_base + member.expr_span.start == *id && member.abstract_
                }) {
                    return Ok(false);
                }
                self.class_value(check, output, span)?;
                output.push_at(Instruction::DefaultClassInstance, span);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn validate_modifiers(&self, member: &crate::syntax::Member) -> Result<(), RuntimeError> {
        use crate::syntax::{ExprKind, ModifierKind};
        for modifier in &member.modifiers {
            let supported = match modifier.kind {
                ModifierKind::Local
                | ModifierKind::Const
                | ModifierKind::Hidden
                | ModifierKind::Fixed => true,
                ModifierKind::Abstract => true,
                ModifierKind::Open => matches!(member.expr.kind, ExprKind::Class { .. }),
                ModifierKind::External => self.resolved.standard_library,
            };
            if !supported {
                return Err(
                    unsupported_type(&format!("{} modifiers", modifier.kind.spelling()))
                        .at(modifier.span),
                );
            }
        }
        Ok(())
    }
}

// StrictMath.pow specifies NaN for |base| == 1 with an infinite exponent,
// and for every NaN exponent. Generic libm follows C's different 1**NaN rule.
fn float_power(base: f64, exponent: f64) -> f64 {
    if exponent.is_nan() || (base.abs() == 1.0 && exponent.is_infinite()) {
        f64::NAN
    } else {
        libm::pow(base, exponent)
    }
}

fn cannot_infer_parent() -> RuntimeError {
    let mut error = RuntimeError::new(ErrorKind::Type, "Cannot tell which parent to amend.");
    error.hint = Some("Please specify a parent explicitly, for example `new Person { ... }` instead of `new { ... }`.".into());
    error
}
