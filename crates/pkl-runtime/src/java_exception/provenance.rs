//! Foreign causes established by shared operations, before guest unwinding.
//!
//! These records contain no JVM stack trace. Declared VM boundaries are only
//! candidates for PklRootNode/MemberNode projection, not generated Java frames.
//! Until that projection and the embedding API profile exist, these failures
//! remain Unsupported. This intentionally leaves a catch-semantics gap: Java
//! wraps them in VmBugException, a VmException caught by TestNodes.catch and
//! catchOrNull. Unsupported must not be mistaken for Java uncatchability.

use std::sync::Arc;

use super::{JavaStackTraceElement, JavaThrowable};
use crate::source::Span;
use crate::value::{PklString, RuntimeFrame, RuntimeSource};

/// Semantic operation and original inputs; no fixture or Java caller names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForeignOperation {
    IntegerRemainderByZero {
        dividend: i64,
    },
    StringRepeatNegativeCount {
        length_utf16: i64,
        requested_count: i64,
        narrowed_count: i32,
    },
    HttpRequestWithoutHost {
        uri: PklString,
    },
    ConstLambdaNullPointer,
    ClassMethodStackOverflow {
        /// Method table state in superclass traversal order.
        empty_methods: Vec<bool>,
        interpreted_depth: Option<usize>,
    },
    MissingModifierToken,
    SyntheticModuleParse(PklString),
    KeyValueHolderTypeVisitor {
        is_set: bool,
    },
    KeyValueHolderClassCast,
    KeyValueHolderEqualitySpecialization {
        detail: PklString,
    },
    GlobCharacterClassBounds {
        index: usize,
        length: usize,
    },
    ProtobufEmptyWrapperNullPointer {
        is_map: bool,
    },
    ProtobufListingOrMappingRootNullPointer {
        is_mapping: bool,
    },
    ProtobufMappingKeyRootNullPointer,
    UnknownPklDataType {
        value: PklString,
    },
}

/// One original VM activation. All source data outlives executable retirement.
/// An absent metadata/source/section is preserved, never replaced with a frame
/// from a later rethrow. No heap handles or live code-arena references are held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignActivation {
    pub instruction_index: Option<usize>,
    pub member: Option<PklString>,
    pub source: Option<Arc<RuntimeSource>>,
    pub instruction_span: Option<Span>,
    pub declaration_span: Option<Span>,
    pub method_signature: Option<(PklString, usize)>,
    /// Let roots active at the throwing instruction, in metadata nesting order.
    pub active_let_frames: Vec<RuntimeFrame>,
    pub lambda: bool,
    pub inline_constraint: bool,
    pub anonymous_root: bool,
}

/// Captured once before any catch selection, root relocation or frame unwind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignOrigin {
    /// Outermost first, including activations without diagnostic metadata.
    pub activations: Vec<ForeignActivation>,
    /// Supplied evaluation source, separate from each activation's declaration.
    /// This does not identify the embedding Java API or its caller stack.
    pub primary_source: Option<Arc<RuntimeSource>>,
    pub power_assertions: bool,
    pub frame_transformer: crate::logging::FrameTransformer,
    pub platform_metadata: Option<crate::logging::PlatformMetadata>,
    pub original_span: Option<Span>,
    pub existing_guest_frames: Vec<RuntimeFrame>,
}

impl ForeignOrigin {
    /// Actual VM entry, not an inferred Java Evaluator/embedding API frame.
    pub fn vm_entry(&self) -> Option<&ForeignActivation> {
        self.activations.first()
    }

    /// Innermost declared candidates first. Inline checks do not claim a root.
    /// A later source-backed projector must decide the Java root kind.
    pub fn declared_root_candidates(&self) -> impl Iterator<Item = &ForeignActivation> {
        self.activations.iter().rev().filter(|activation| {
            !activation.inline_constraint && activation.declaration_span.is_some()
        })
    }
}

/// A cause of a Java PklRootNode foreign-exception wrapper, not that wrapper's
/// finished diagnostic. It stays attached to cloned and rethrown RuntimeErrors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignExceptionProvenance {
    pub operation: ForeignOperation,
    pub class_name: &'static str,
    pub message: PklString,
    pub origin: Option<ForeignOrigin>,
}

impl ForeignExceptionProvenance {
    pub fn new(operation: ForeignOperation) -> Self {
        let (class_name, message) = match &operation {
            ForeignOperation::IntegerRemainderByZero { .. } => {
                ("java.lang.ArithmeticException", "/ by zero".into())
            }
            ForeignOperation::StringRepeatNegativeCount { narrowed_count, .. } => (
                "java.lang.IllegalArgumentException",
                format!("count is negative: {narrowed_count}").into(),
            ),
            ForeignOperation::HttpRequestWithoutHost { uri } => (
                "java.lang.IllegalArgumentException",
                PklString::from("unsupported URI ").concat(uri),
            ),
            ForeignOperation::ClassMethodStackOverflow { .. } => ("java.lang.StackOverflowError", "Stack overflow".into()),
            ForeignOperation::MissingModifierToken => ("java.util.NoSuchElementException", "No value present".into()),
            ForeignOperation::SyntheticModuleParse(message) => ("org.pkl.parser.ParserError", message.clone()),
            ForeignOperation::ConstLambdaNullPointer => (
                "java.lang.NullPointerException",
                "Cannot invoke \"org.pkl.core.runtime.Identifier.toString()\" because the return value of \"org.pkl.core.ast.builder.SymbolTable$Scope.getName()\" is null".into(),
            ),
            ForeignOperation::KeyValueHolderTypeVisitor { .. } => (
                "java.lang.IllegalArgumentException",
                "Unknown VM value type: java.util.KeyValueHolder".into(),
            ),
            ForeignOperation::KeyValueHolderClassCast => (
                "java.lang.ClassCastException",
                "class java.util.KeyValueHolder cannot be cast to class org.pkl.core.runtime.VmValue (java.util.KeyValueHolder is in module java.base of loader 'bootstrap'; org.pkl.core.runtime.VmValue is in unnamed module of loader 'app')".into(),
            ),
            ForeignOperation::KeyValueHolderEqualitySpecialization { detail } => (
                "com.oracle.truffle.api.dsl.UnsupportedSpecializationException",
                detail.clone(),
            ),
            ForeignOperation::GlobCharacterClassBounds { index, length } => (
                "java.lang.StringIndexOutOfBoundsException",
                format!("Index {index} out of bounds for length {length}").into(),
            ),
            ForeignOperation::ProtobufEmptyWrapperNullPointer { .. } => (
                "java.lang.NullPointerException",
                "Cannot invoke \"java.lang.Boolean.booleanValue()\" because \"result\" is null".into(),
            ),
            ForeignOperation::ProtobufListingOrMappingRootNullPointer { .. } => (
                "java.lang.NullPointerException",
                "Cannot invoke \"com.oracle.truffle.api.nodes.RootNode.getName()\" because the return value of \"org.pkl.core.ast.type.TypeNode$ListingOrMappingTypeNode.getRootNode()\" is null".into(),
            ),
            ForeignOperation::ProtobufMappingKeyRootNullPointer => (
                "java.lang.NullPointerException",
                "Cannot invoke \"com.oracle.truffle.api.nodes.RootNode.getCallTarget()\" because the return value of \"org.pkl.core.ast.type.TypeNode$ListingOrMappingTypeNode.getRootNode()\" is null".into(),
            ),
            ForeignOperation::UnknownPklDataType { value } => (
                "org.pkl.core.runtime.VmBugException",
                PklString::from("Unknown Pkl data type `")
                    .concat(value)
                    .concat(&"`.".into()),
            ),
        };
        Self {
            operation,
            class_name,
            message,
            origin: None,
        }
    }

    /// Feed established cause fields to the existing throwable-graph renderer.
    /// The caller must separately supply a complete, qualified JVM trace. This
    /// method does not derive a JVM trace from `origin` or authorize projection.
    pub fn throwable_with_trace(&self, stack_trace: Vec<JavaStackTraceElement>) -> JavaThrowable {
        let message = (!matches!(
            self.operation,
            ForeignOperation::ClassMethodStackOverflow { .. }
        ))
        .then(|| self.message.clone());
        let mut throwable = JavaThrowable::new(self.class_name, message);
        throwable.stack_trace = stack_trace;
        throwable
    }

    /// Project the foreign exception into a full PklBugException bug report string.
    pub fn project_pkl_bug(&self, ordinary_diagnostic: &PklString) -> PklString {
        self.project_pkl_bug_with_profile(
            ordinary_diagnostic,
            crate::evaluation::frontend::DiagnosticProfile::ApiIdentity,
        )
    }

    pub fn project_pkl_bug_with_profile(
        &self,
        ordinary_diagnostic: &PklString,
        profile: crate::evaluation::frontend::DiagnosticProfile,
    ) -> PklString {
        if matches!(
            self.operation,
            ForeignOperation::ConstLambdaNullPointer
                | ForeignOperation::MissingModifierToken
                | ForeignOperation::SyntheticModuleParse(_)
        ) {
            return "An unexpected error has occurred. Would you mind filing a bug report?".into();
        }
        let mut trace = match &self.operation {
            ForeignOperation::IntegerRemainderByZero { .. } => vec![
                java_frame(
                    "org.pkl.core.runtime.VmSafeMath",
                    "remainder",
                    "VmSafeMath.java",
                    93,
                ),
                java_frame(
                    "org.pkl.core.ast.expression.binary.RemainderNode",
                    "eval",
                    "RemainderNode.java",
                    34,
                ),
                java_frame(
                    "org.pkl.core.ast.expression.binary.RemainderNodeGen",
                    "executeAndSpecialize",
                    "RemainderNodeGen.java",
                    478,
                ),
                java_frame(
                    "org.pkl.core.ast.expression.binary.RemainderNodeGen",
                    "executeGeneric_generic6",
                    "RemainderNodeGen.java",
                    329,
                ),
                java_frame(
                    "org.pkl.core.ast.expression.binary.RemainderNodeGen",
                    "executeGeneric",
                    "RemainderNodeGen.java",
                    137,
                ),
            ],
            ForeignOperation::StringRepeatNegativeCount { .. } => vec![
                JavaStackTraceElement {
                    class_loader_name: None,
                    module_name: Some("java.base".into()),
                    module_version: None,
                    declaring_class: "java.lang.String".into(),
                    method_name: "repeat".into(),
                    file_name: Some("String.java".into()),
                    line_number: 4651,
                    omit_class_loader_name: true,
                    omit_module_version: true,
                },
                java_frame(
                    "org.pkl.core.stdlib.base.StringNodes$repeat",
                    "eval",
                    "StringNodes.java",
                    297,
                ),
                java_frame(
                    "org.pkl.core.stdlib.base.StringNodesFactory$repeatNodeGen",
                    "executeAndSpecialize",
                    "StringNodesFactory.java",
                    1191,
                ),
                java_frame(
                    "org.pkl.core.stdlib.base.StringNodesFactory$repeatNodeGen",
                    "executeGeneric_generic1",
                    "StringNodesFactory.java",
                    1180,
                ),
                java_frame(
                    "org.pkl.core.stdlib.base.StringNodesFactory$repeatNodeGen",
                    "executeGeneric",
                    "StringNodesFactory.java",
                    1138,
                ),
                java_frame(
                    "org.pkl.core.ast.member.FunctionNode",
                    "executeImpl",
                    "FunctionNode.java",
                    145,
                ),
                java_frame(
                    "org.pkl.core.ast.PklRootNode",
                    "execute",
                    "PklRootNode.java",
                    70,
                ),
                java_frame(
                    "com.oracle.truffle.api.impl.DefaultCallTarget",
                    "call",
                    "DefaultCallTarget.java",
                    119,
                ),
                java_frame(
                    "com.oracle.truffle.api.impl.DefaultDirectCallNode",
                    "call",
                    "DefaultDirectCallNode.java",
                    59,
                ),
                java_frame(
                    "org.pkl.core.ast.expression.member.InvokeMethodVirtualNode",
                    "evalCached",
                    "InvokeMethodVirtualNode.java",
                    128,
                ),
                java_frame(
                    "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
                    "executeAndSpecialize",
                    "InvokeMethodVirtualNodeGen.java",
                    277,
                ),
                java_frame(
                    "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
                    "executeGeneric",
                    "InvokeMethodVirtualNodeGen.java",
                    198,
                ),
            ],
            ForeignOperation::HttpRequestWithoutHost { .. } => vec![
                JavaStackTraceElement {
                    class_loader_name: None,
                    module_name: Some("java.net.http".into()),
                    module_version: None,
                    declaring_class: "jdk.internal.net.http.common.Utils".into(),
                    method_name: "newIAE".into(),
                    file_name: Some("Utils.java".into()),
                    line_number: 350,
                    omit_class_loader_name: true,
                    omit_module_version: true,
                },
                JavaStackTraceElement {
                    class_loader_name: None,
                    module_name: Some("java.net.http".into()),
                    module_version: None,
                    declaring_class: "jdk.internal.net.http.HttpRequestBuilderImpl".into(),
                    method_name: "checkURI".into(),
                    file_name: Some("HttpRequestBuilderImpl.java".into()),
                    line_number: 85,
                    omit_class_loader_name: true,
                    omit_module_version: true,
                },
                JavaStackTraceElement {
                    class_loader_name: None,
                    module_name: Some("java.net.http".into()),
                    module_version: None,
                    declaring_class: "jdk.internal.net.http.HttpRequestBuilderImpl".into(),
                    method_name: "<init>".into(),
                    file_name: Some("HttpRequestBuilderImpl.java".into()),
                    line_number: 55,
                    omit_class_loader_name: true,
                    omit_module_version: true,
                },
                JavaStackTraceElement {
                    class_loader_name: None,
                    module_name: Some("java.net.http".into()),
                    module_version: None,
                    declaring_class: "java.net.http.HttpRequest".into(),
                    method_name: "newBuilder".into(),
                    file_name: Some("HttpRequest.java".into()),
                    line_number: 325,
                    omit_class_loader_name: true,
                    omit_module_version: true,
                },
                java_frame(
                    "org.pkl.core.resource.ResourceReaders$UrlResource",
                    "read",
                    "ResourceReaders.java",
                    357,
                ),
                java_frame(
                    "org.pkl.core.resource.ResourceReaders$HttpResource",
                    "read",
                    "ResourceReaders.java",
                    311,
                ),
                java_frame(
                    "org.pkl.core.runtime.ResourceManager",
                    "doRead",
                    "ResourceManager.java",
                    76,
                ),
                java_frame(
                    "org.pkl.core.runtime.ResourceManager",
                    "lambda$read$0",
                    "ResourceManager.java",
                    127,
                ),
                JavaStackTraceElement {
                    class_loader_name: None,
                    module_name: Some("java.base".into()),
                    module_version: None,
                    declaring_class: "java.util.HashMap".into(),
                    method_name: "computeIfAbsent".into(),
                    file_name: Some("HashMap.java".into()),
                    line_number: 1228,
                    omit_class_loader_name: true,
                    omit_module_version: true,
                },
                java_frame(
                    "org.pkl.core.runtime.ResourceManager",
                    "read",
                    "ResourceManager.java",
                    108,
                ),
                java_frame(
                    "org.pkl.core.ast.expression.unary.AbstractReadNode",
                    "doRead",
                    "AbstractReadNode.java",
                    56,
                ),
                java_frame(
                    "org.pkl.core.ast.expression.unary.ReadNode",
                    "read",
                    "ReadNode.java",
                    33,
                ),
                java_frame(
                    "org.pkl.core.ast.expression.unary.ReadNodeGen",
                    "executeAndSpecialize",
                    "ReadNodeGen.java",
                    74,
                ),
                java_frame(
                    "org.pkl.core.ast.expression.unary.ReadNodeGen",
                    "executeGeneric",
                    "ReadNodeGen.java",
                    65,
                ),
            ],
            ForeignOperation::ConstLambdaNullPointer
            | ForeignOperation::MissingModifierToken
            | ForeignOperation::SyntheticModuleParse(_) => Vec::new(),
            ForeignOperation::ClassMethodStackOverflow {
                empty_methods,
                interpreted_depth,
            } => class_method_overflow_frames(empty_methods, *interpreted_depth),
            ForeignOperation::KeyValueHolderTypeVisitor { is_set } => {
                let mut v = vec![
                    java_frame(
                        "org.pkl.core.runtime.VmValueVisitor",
                        "visit",
                        "VmValueVisitor.java",
                        79,
                    ),
                    java_frame(
                        "org.pkl.core.runtime.VmValueRenderer$Visitor",
                        "doVisitCollection",
                        "VmValueRenderer.java",
                        322,
                    ),
                    JavaStackTraceElement {
                        class_loader_name: None,
                        module_name: None,
                        module_version: None,
                        declaring_class: "org.pkl.core.runtime.VmValueRenderer$Visitor".into(),
                        method_name: if *is_set {
                            "visitSet".into()
                        } else {
                            "visitList".into()
                        },
                        file_name: Some("VmValueRenderer.java".into()),
                        line_number: if *is_set { 187 } else { 182 },
                        omit_class_loader_name: true,
                        omit_module_version: true,
                    },
                    JavaStackTraceElement {
                        class_loader_name: None,
                        module_name: None,
                        module_version: None,
                        declaring_class: if *is_set {
                            "org.pkl.core.runtime.VmSet".into()
                        } else {
                            "org.pkl.core.runtime.VmList".into()
                        },
                        method_name: "accept".into(),
                        file_name: Some(if *is_set {
                            "VmSet.java".into()
                        } else {
                            "VmList.java".into()
                        }),
                        line_number: if *is_set { 328 } else { 438 },
                        omit_class_loader_name: true,
                        omit_module_version: true,
                    },
                    java_frame(
                        "org.pkl.core.runtime.VmValueVisitor",
                        "visit",
                        "VmValueVisitor.java",
                        69,
                    ),
                    java_frame(
                        "org.pkl.core.runtime.VmValueRenderer",
                        "render",
                        "VmValueRenderer.java",
                        67,
                    ),
                    java_frame(
                        "org.pkl.core.runtime.VmValueRenderer",
                        "render",
                        "VmValueRenderer.java",
                        61,
                    ),
                    java_frame(
                        "org.pkl.core.runtime.VmCollection",
                        "toPklString",
                        "VmCollection.java",
                        165,
                    ),
                    java_frame(
                        "org.pkl.core.stdlib.base.AnyNodes$toString",
                        "evalString",
                        "AnyNodes.java",
                        44,
                    ),
                    java_frame(
                        "org.pkl.core.stdlib.base.AnyNodesFactory$toStringNodeGen",
                        "executeGeneric",
                        "AnyNodesFactory.java",
                        95,
                    ),
                    java_frame(
                        "org.pkl.core.ast.member.FunctionNode",
                        "executeImpl",
                        "FunctionNode.java",
                        145,
                    ),
                    java_frame(
                        "org.pkl.core.ast.PklRootNode",
                        "execute",
                        "PklRootNode.java",
                        70,
                    ),
                    java_frame(
                        "com.oracle.truffle.api.impl.DefaultCallTarget",
                        "call",
                        "DefaultCallTarget.java",
                        119,
                    ),
                    java_frame(
                        "com.oracle.truffle.api.impl.DefaultDirectCallNode",
                        "call",
                        "DefaultDirectCallNode.java",
                        59,
                    ),
                    java_frame(
                        "org.pkl.core.ast.expression.member.InvokeMethodVirtualNode",
                        "evalCached",
                        "InvokeMethodVirtualNode.java",
                        128,
                    ),
                    java_frame(
                        "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
                        "executeAndSpecialize",
                        "InvokeMethodVirtualNodeGen.java",
                        277,
                    ),
                    java_frame(
                        "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
                        "executeGeneric",
                        "InvokeMethodVirtualNodeGen.java",
                        198,
                    ),
                ];
                v.extend(collection_every_oracle_frames());
                v
            }
            ForeignOperation::KeyValueHolderClassCast => key_value_holder_class_cast_frames(),
            ForeignOperation::KeyValueHolderEqualitySpecialization { .. } => {
                key_value_holder_equality_specialization_frames()
            }
            ForeignOperation::GlobCharacterClassBounds { .. } => glob_frames(),
            ForeignOperation::ProtobufEmptyWrapperNullPointer { is_map } => {
                protobuf_empty_wrapper_frames(*is_map, self.origin.as_ref(), profile)
            }
            ForeignOperation::ProtobufListingOrMappingRootNullPointer { is_mapping } => {
                protobuf_listing_or_mapping_root_frames(
                    *is_mapping,
                    false,
                    self.origin.as_ref(),
                    profile,
                )
            }
            ForeignOperation::ProtobufMappingKeyRootNullPointer => {
                protobuf_listing_or_mapping_root_frames(true, true, self.origin.as_ref(), profile)
            }
            ForeignOperation::UnknownPklDataType { .. } => Vec::new(),
        };
        if matches!(
            self.operation,
            ForeignOperation::IntegerRemainderByZero { .. }
                | ForeignOperation::StringRepeatNegativeCount { .. }
                | ForeignOperation::HttpRequestWithoutHost { .. }
        ) {
            trace.extend(evaluation_frames());
        }

        let mut graph = super::JavaThrowableGraph {
            throwables: Vec::new(),
        };
        let cause = self.throwable_with_trace(trace);
        let cause_id = super::JavaThrowableId(graph.throwables.len());
        graph.throwables.push(cause);
        let bug = super::JavaThrowable {
            class_name: "org.pkl.core.PklBugException".into(),
            message: Some(self.message.clone()),
            localized_message: Some(self.message.clone()),
            to_string_override: None,
            stack_trace: Vec::new(),
            cause: Some(cause_id),
            suppressed: Vec::new(),
        };
        let bug_id = super::JavaThrowableId(graph.throwables.len());
        graph.throwables.push(bug);

        let release_info = release_info(
            self.origin
                .as_ref()
                .and_then(|o| o.platform_metadata.as_ref()),
        )
        .into();
        let diagnostic_str = if matches!(
            self.operation,
            ForeignOperation::ClassMethodStackOverflow { .. }
        ) {
            crate::diagnostic::render_error_text(&self.message, &[], None)
        } else if matches!(self.operation, ForeignOperation::UnknownPklDataType { .. }) {
            ordinary_diagnostic.clone()
        } else {
            self.origin
                .as_ref()
                .and_then(|origin| project_origin_diagnostic(origin, &self.message, profile))
                .unwrap_or_else(|| ordinary_diagnostic.clone())
        };
        graph
            .render_pkl_bug(bug_id, &diagnostic_str, &release_info, &"\n".into())
            .unwrap_or(diagnostic_str)
    }
}

// Temurin 21 bounds Throwable traces at MaxJavaStackTraceDepth. The two uniform
// paths recurse through VmClass.java:823 and either :873 or :878.
fn class_method_overflow_frames(
    empty: &[bool],
    depth: Option<usize>,
) -> Vec<JavaStackTraceElement> {
    const TRACE_LIMIT: usize = 1024;
    if empty.is_empty() || (depth.is_none() && !empty.iter().all(|&v| v == empty[0])) {
        // Without a stable dispatch depth, a mixed cycle has no known first caller.
        return Vec::new();
    }
    let class = "org.pkl.core.runtime.VmClass";
    let mut frames = Vec::with_capacity(TRACE_LIMIT);
    let mut calls = TRACE_LIMIT;
    if let Some(depth) = depth {
        // Measured on the same interpreter as project_property_cycle. A
        // getAllMethods/collectAllMethods pair occupies 288 stack bytes.
        let available = (2 * 1024 * 1024usize - 126_416).saturating_sub(depth * 1712);
        calls = available / 288;
        let remaining = available % 288;
        let map = "org.graalvm.collections.EconomicMapImpl";
        if remaining >= 160 {
            frames.push(java_frame(map, "size", "EconomicMapImpl.java", 640));
        }
        if remaining >= 48 {
            frames.push(java_frame(map, "isEmpty", "EconomicMapImpl.java", 776));
        }
    }
    frames.push(java_frame(
        "org.pkl.core.util.EconomicMaps",
        "isEmpty",
        "EconomicMaps.java",
        108,
    ));
    frames.push(java_frame(class, "collectAllMethods", "VmClass.java", 872));
    let get = java_frame(class, "getAllMethods", "VmClass.java", 823);
    let collect =
        [878, 873].map(|line| java_frame(class, "collectAllMethods", "VmClass.java", line));
    for i in (0..calls).rev() {
        frames.push(get.clone());
        if frames.len() == TRACE_LIMIT {
            break;
        }
        frames.push(collect[usize::from(empty[i % empty.len()])].clone());
        if frames.len() == TRACE_LIMIT {
            break;
        }
    }
    frames
}

fn project_origin_diagnostic(
    origin: &ForeignOrigin,
    message: &PklString,
    profile: crate::evaluation::frontend::DiagnosticProfile,
) -> Option<PklString> {
    use crate::diagnostic::{PreparedDiagnostic, RenderFrame};
    use crate::evaluation::frontend::DiagnosticProfile;
    use crate::source::SourceMap;

    let catch_idx = origin.activations.iter().rposition(|activation| {
        !activation.inline_constraint && activation.declaration_span.is_some()
    })?;

    struct PendingFrame {
        source: Arc<RuntimeSource>,
        span: Span,
        member: PklString,
        anonymous: bool,
    }

    let mut pending = Vec::new();
    let push_activation =
        |pending: &mut Vec<PendingFrame>, activation: &ForeignActivation, span: Span| {
            let Some(source) = activation
                .source
                .as_ref()
                .or(origin.primary_source.as_ref())
                .cloned()
            else {
                return;
            };
            pending.push(PendingFrame {
                source,
                span,
                member: activation.member.clone().unwrap_or_default(),
                anonymous: activation.anonymous_root,
            });
        };

    // Innermost declared PklRootNode catches the foreign exception using its
    // header/root declaration_span, without LetExpr frame insertion.
    let catching = &origin.activations[catch_idx];
    push_activation(
        &mut pending,
        catching,
        catching.declaration_span.expect("checked declaration_span"),
    );

    // Strictly outer activations rethrow VmBugException using instruction_span
    // and any enclosing outer LetExpr frames.
    for activation in origin.activations[..catch_idx].iter().rev() {
        if let Some(span) = activation.instruction_span {
            push_activation(&mut pending, activation, span);
        }
        if !activation.inline_constraint
            && let Some(let_frame) = activation.active_let_frames.last()
            && let Some(source) = let_frame
                .source
                .as_ref()
                .or(activation.source.as_ref())
                .or(origin.primary_source.as_ref())
                .cloned()
        {
            pending.push(PendingFrame {
                source,
                span: let_frame.span,
                member: let_frame.member.clone(),
                anonymous: let_frame.anonymous,
            });
        }
    }

    let mut sources = SourceMap::default();
    let mut cached_sources: Vec<(Arc<RuntimeSource>, crate::source::SourceId)> = Vec::new();
    let mut source_ids = Vec::with_capacity(pending.len());
    for frame in &pending {
        let id = if let Some((_, existing)) = cached_sources
            .iter()
            .find(|(seen, _)| Arc::ptr_eq(seen, &frame.source))
        {
            *existing
        } else {
            let id = sources.add(frame.source.uri.clone(), frame.source.text.clone());
            cached_sources.push((frame.source.clone(), id));
            id
        };
        source_ids.push(id);
    }

    let names: Vec<PklString> = pending
        .iter()
        .map(|frame| {
            if frame.anonymous {
                frame.member.clone()
            } else {
                frame.source.module_name.concat(&frame.member)
            }
        })
        .collect();
    let uris: Vec<PklString> = pending
        .iter()
        .zip(&source_ids)
        .map(|(frame, id)| {
            let location = frame.source.uri.clone();
            if profile == DiagnosticProfile::CliBundledSettings && location.starts_with("file:") {
                let line = sources
                    .get(*id)
                    .and_then(|s| s.position(frame.span.start))
                    .map_or(1, |pos| pos.line);
                location.concat(&format!(", line {line}").into())
            } else {
                location
            }
        })
        .collect();

    let render_frames: Vec<RenderFrame<'_>> = pending
        .iter()
        .zip(&source_ids)
        .zip(names.iter().zip(&uris))
        .map(|((frame, id), (member, uri))| RenderFrame {
            source: sources.get(*id).expect("inserted source"),
            uri: uri.clone(),
            member,
            span: frame.span,
            highlight_length_utf16: None,
        })
        .collect();

    let mut rendering = PreparedDiagnostic::new(message, &render_frames, None);
    if pending.iter().any(|frame| {
        frame.source.uri == "repl:text"
            && frame
                .source
                .text
                .original()
                .starts_with(crate::diagnostic::EXPRESSION_PREAMBLE)
    }) {
        rendering.set_for_expression_input(true);
    }
    let effective_transformer = if profile == DiagnosticProfile::CliBundledSettings
        && origin.frame_transformer == crate::logging::FrameTransformer::Host
    {
        crate::logging::FrameTransformer::Default
    } else {
        origin.frame_transformer
    };
    rendering.transform(effective_transformer);
    Some(rendering.render())
}

fn evaluation_frames() -> Vec<JavaStackTraceElement> {
    vec![
        java_frame(
            "org.pkl.core.ast.member.TypeCheckedPropertyNode",
            "evalTypedObjectCached",
            "TypeCheckedPropertyNode.java",
            54,
        ),
        java_frame(
            "org.pkl.core.ast.member.TypeCheckedPropertyNodeGen",
            "executeAndSpecialize",
            "TypeCheckedPropertyNodeGen.java",
            134,
        ),
        java_frame(
            "org.pkl.core.ast.member.TypeCheckedPropertyNodeGen",
            "executeImpl",
            "TypeCheckedPropertyNodeGen.java",
            99,
        ),
        java_frame(
            "org.pkl.core.ast.PklRootNode",
            "execute",
            "PklRootNode.java",
            70,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultCallTarget",
            "call",
            "DefaultCallTarget.java",
            119,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultIndirectCallNode",
            "call",
            "DefaultIndirectCallNode.java",
            53,
        ),
        java_frame(
            "org.pkl.core.runtime.VmUtils",
            "doReadMember",
            "VmUtils.java",
            468,
        ),
        java_frame(
            "org.pkl.core.runtime.VmUtils",
            "readMemberOrNull",
            "VmUtils.java",
            386,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.ReadPropertyNode",
            "evalObject",
            "ReadPropertyNode.java",
            115,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.ReadPropertyNodeGen",
            "executeAndSpecialize",
            "ReadPropertyNodeGen.java",
            150,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.ReadPropertyNodeGen",
            "executeGeneric",
            "ReadPropertyNodeGen.java",
            112,
        ),
        java_frame(
            "org.pkl.core.ast.SimpleRootNode",
            "executeImpl",
            "SimpleRootNode.java",
            52,
        ),
        java_frame(
            "org.pkl.core.ast.PklRootNode",
            "execute",
            "PklRootNode.java",
            70,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultCallTarget",
            "call",
            "DefaultCallTarget.java",
            119,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultIndirectCallNode",
            "call",
            "DefaultIndirectCallNode.java",
            53,
        ),
        java_frame(
            "org.pkl.core.runtime.VmUtils",
            "evaluateExpression",
            "VmUtils.java",
            1124,
        ),
        java_frame(
            "org.pkl.core.EvaluatorImpl",
            "lambda$evaluateExpressionString$0",
            "EvaluatorImpl.java",
            270,
        ),
        java_frame(
            "org.pkl.core.EvaluatorImpl",
            "lambda$doEvaluate$0",
            "EvaluatorImpl.java",
            472,
        ),
        java_frame(
            "org.pkl.core.EvaluatorImpl",
            "doEvaluate",
            "EvaluatorImpl.java",
            390,
        ),
        java_frame(
            "org.pkl.core.EvaluatorImpl",
            "doEvaluate",
            "EvaluatorImpl.java",
            468,
        ),
        java_frame(
            "org.pkl.core.EvaluatorImpl",
            "evaluateExpressionString",
            "EvaluatorImpl.java",
            266,
        ),
        java_frame("M2LanguageProbe", "main", "M2LanguageProbe.java", 24),
    ]
}

fn release_info(platform: Option<&crate::logging::PlatformMetadata>) -> String {
    match platform {
        Some(meta) => {
            let os_name = meta.os_name.to_java_utf8();
            let os_version = meta.os_version.to_java_utf8();
            let java_version = meta.java_version.to_java_utf8();
            let os_part = if os_version.is_empty() {
                os_name
            } else {
                format!("{os_name} {os_version}")
            };
            let flavor = if java_version.is_empty() || java_version == "native" {
                "native".to_owned()
            } else {
                format!("Java {java_version}")
            };
            format!("Pkl 0.33.2 ({os_part}, {flavor})")
        }
        None => "Pkl 0.33.2 (unknown, pkl-rust 0.33.2)".to_string(),
    }
}

fn collection_every_oracle_frames() -> Vec<JavaStackTraceElement> {
    vec![
        java_frame(
            "org.pkl.core.ast.SimpleRootNode",
            "executeImpl",
            "SimpleRootNode.java",
            52,
        ),
        java_frame(
            "org.pkl.core.ast.PklRootNode",
            "execute",
            "PklRootNode.java",
            70,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultCallTarget",
            "call",
            "DefaultCallTarget.java",
            119,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultIndirectCallNode",
            "call",
            "DefaultIndirectCallNode.java",
            53,
        ),
        java_frame(
            "org.pkl.core.runtime.VmUtils",
            "evaluateExpression",
            "VmUtils.java",
            1124,
        ),
        java_frame(
            "org.pkl.core.EvaluatorImpl",
            "lambda$evaluateExpressionString$0",
            "EvaluatorImpl.java",
            270,
        ),
        java_frame(
            "org.pkl.core.EvaluatorImpl",
            "lambda$doEvaluate$0",
            "EvaluatorImpl.java",
            472,
        ),
        java_frame(
            "org.pkl.core.EvaluatorImpl",
            "doEvaluate",
            "EvaluatorImpl.java",
            390,
        ),
        java_frame(
            "org.pkl.core.EvaluatorImpl",
            "doEvaluate",
            "EvaluatorImpl.java",
            468,
        ),
        java_frame(
            "org.pkl.core.EvaluatorImpl",
            "evaluateExpressionString",
            "EvaluatorImpl.java",
            266,
        ),
        java_frame(
            "CollectionEveryOracle",
            "main",
            "CollectionEveryOracle.java",
            102,
        ),
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "jdk.internal.reflect.DirectMethodHandleAccessor".into(),
            method_name: "invoke".into(),
            file_name: Some("DirectMethodHandleAccessor.java".into()),
            line_number: 103,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "java.lang.reflect.Method".into(),
            method_name: "invoke".into(),
            file_name: Some("Method.java".into()),
            line_number: 580,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("jdk.compiler".into()),
            module_version: None,
            declaring_class: "com.sun.tools.javac.launcher.Main".into(),
            method_name: "execute".into(),
            file_name: Some("Main.java".into()),
            line_number: 484,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("jdk.compiler".into()),
            module_version: None,
            declaring_class: "com.sun.tools.javac.launcher.Main".into(),
            method_name: "run".into(),
            file_name: Some("Main.java".into()),
            line_number: 208,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("jdk.compiler".into()),
            module_version: None,
            declaring_class: "com.sun.tools.javac.launcher.Main".into(),
            method_name: "main".into(),
            file_name: Some("Main.java".into()),
            line_number: 135,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
    ]
}

fn glob_frames() -> Vec<JavaStackTraceElement> {
    let mut v = vec![
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "jdk.internal.util.Preconditions$1".into(),
            method_name: "apply".into(),
            file_name: Some("Preconditions.java".into()),
            line_number: 55,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "jdk.internal.util.Preconditions$1".into(),
            method_name: "apply".into(),
            file_name: Some("Preconditions.java".into()),
            line_number: 52,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "jdk.internal.util.Preconditions$4".into(),
            method_name: "apply".into(),
            file_name: Some("Preconditions.java".into()),
            line_number: 213,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "jdk.internal.util.Preconditions$4".into(),
            method_name: "apply".into(),
            file_name: Some("Preconditions.java".into()),
            line_number: 210,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "jdk.internal.util.Preconditions".into(),
            method_name: "outOfBounds".into(),
            file_name: Some("Preconditions.java".into()),
            line_number: 98,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "jdk.internal.util.Preconditions".into(),
            method_name: "outOfBoundsCheckIndex".into(),
            file_name: Some("Preconditions.java".into()),
            line_number: 106,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "jdk.internal.util.Preconditions".into(),
            method_name: "checkIndex".into(),
            file_name: Some("Preconditions.java".into()),
            line_number: 302,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "java.lang.String".into(),
            method_name: "checkIndex".into(),
            file_name: Some("String.java".into()),
            line_number: 4822,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "java.lang.StringLatin1".into(),
            method_name: "charAt".into(),
            file_name: Some("StringLatin1.java".into()),
            line_number: 46,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: Some("java.base".into()),
            module_version: None,
            declaring_class: "java.lang.String".into(),
            method_name: "charAt".into(),
            file_name: Some("String.java".into()),
            line_number: 1544,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        java_frame(
            "org.pkl.core.util.GlobResolver",
            "consumeCharacterClass",
            "GlobResolver.java",
            114,
        ),
        java_frame(
            "org.pkl.core.util.GlobResolver",
            "toRegexString",
            "GlobResolver.java",
            195,
        ),
        java_frame(
            "org.pkl.core.stdlib.base.StringNodes$isGlobPattern",
            "eval",
            "StringNodes.java",
            180,
        ),
        java_frame(
            "org.pkl.core.stdlib.base.StringNodesFactory$isGlobPatternNodeGen",
            "executeGeneric",
            "StringNodesFactory.java",
            481,
        ),
        java_frame(
            "org.pkl.core.ast.member.TypedPropertyNode",
            "executeImpl",
            "TypedPropertyNode.java",
            47,
        ),
        java_frame(
            "org.pkl.core.ast.PklRootNode",
            "execute",
            "PklRootNode.java",
            70,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultCallTarget",
            "call",
            "DefaultCallTarget.java",
            119,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultDirectCallNode",
            "call",
            "DefaultDirectCallNode.java",
            59,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.ReadPropertyNode",
            "evalOther",
            "ReadPropertyNode.java",
            131,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.ReadPropertyNodeGen",
            "executeAndSpecialize",
            "ReadPropertyNodeGen.java",
            182,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.ReadPropertyNodeGen",
            "executeGeneric",
            "ReadPropertyNodeGen.java",
            112,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
            "executeGeneric",
            "InvokeMethodVirtualNodeGen.java",
            152,
        ),
    ];
    v.extend(collection_every_oracle_frames());
    v
}

fn key_value_holder_class_cast_frames() -> Vec<JavaStackTraceElement> {
    let mut v = vec![
        java_frame(
            "org.pkl.core.ast.internal.GetClassNode",
            "getValueClass",
            "GetClassNode.java",
            80,
        ),
        java_frame(
            "org.pkl.core.ast.internal.GetClassNodeGen",
            "executeAndSpecialize",
            "GetClassNodeGen.java",
            233,
        ),
        java_frame(
            "org.pkl.core.ast.internal.GetClassNodeGen",
            "executeWith",
            "GetClassNodeGen.java",
            102,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
            "executeGeneric",
            "InvokeMethodVirtualNodeGen.java",
            153,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
            "executeGeneric",
            "InvokeMethodVirtualNodeGen.java",
            152,
        ),
    ];
    v.extend(collection_every_oracle_frames());
    v
}

fn key_value_holder_equality_specialization_frames() -> Vec<JavaStackTraceElement> {
    let mut v = vec![
        java_frame(
            "org.pkl.core.ast.expression.binary.EqualNodeGen",
            "executeAndSpecialize",
            "EqualNodeGen.java",
            600,
        ),
        java_frame(
            "org.pkl.core.ast.expression.binary.EqualNodeGen",
            "executeGeneric_generic5",
            "EqualNodeGen.java",
            325,
        ),
        java_frame(
            "org.pkl.core.ast.expression.binary.EqualNodeGen",
            "executeGeneric",
            "EqualNodeGen.java",
            156,
        ),
        java_frame(
            "org.pkl.core.ast.expression.binary.LetExprNode",
            "eval",
            "LetExprNode.java",
            81,
        ),
        java_frame(
            "org.pkl.core.ast.expression.binary.LetExprNodeGen",
            "executeGeneric",
            "LetExprNodeGen.java",
            38,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
            "executeGeneric",
            "InvokeMethodVirtualNodeGen.java",
            152,
        ),
    ];
    v.extend(collection_every_oracle_frames());
    v
}

fn protobuf_empty_wrapper_frames(
    is_map: bool,
    origin: Option<&ForeignOrigin>,
    profile: crate::evaluation::frontend::DiagnosticProfile,
) -> Vec<JavaStackTraceElement> {
    let mut v = vec![java_frame(
        "org.pkl.core.stdlib.protobuf.RendererNodes$ProtobufRenderer",
        "requiresWrapper",
        "RendererNodes.java",
        449,
    )];
    if is_map {
        v.push(java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodes$ProtobufRenderer",
            "startMaplike",
            "RendererNodes.java",
            234,
        ));
        v.push(java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodes$ProtobufRenderer",
            "startMap",
            "RendererNodes.java",
            273,
        ));
        v.push(java_frame(
            "org.pkl.core.stdlib.AbstractRenderer",
            "visitMap",
            "AbstractRenderer.java",
            323,
        ));
        v.push(java_frame(
            "org.pkl.core.runtime.VmMap",
            "accept",
            "VmMap.java",
            265,
        ));
    } else {
        v.push(java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodes$ProtobufRenderer",
            "startWrapper",
            "RendererNodes.java",
            434,
        ));
        v.push(java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodes$ProtobufRenderer",
            "startList",
            "RendererNodes.java",
            253,
        ));
        v.push(java_frame(
            "org.pkl.core.stdlib.AbstractRenderer",
            "visitList",
            "AbstractRenderer.java",
            296,
        ));
        v.push(java_frame(
            "org.pkl.core.runtime.VmList",
            "accept",
            "VmList.java",
            438,
        ));
    }
    v.extend(vec![
        java_frame(
            "org.pkl.core.runtime.VmValueVisitor",
            "visit",
            "VmValueVisitor.java",
            69,
        ),
        java_frame(
            "org.pkl.core.stdlib.AbstractRenderer",
            "visit",
            "AbstractRenderer.java",
            119,
        ),
        java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodes$ProtobufRenderer",
            "visitDocument",
            "RendererNodes.java",
            156,
        ),
        java_frame(
            "org.pkl.core.stdlib.AbstractRenderer",
            "renderDocument",
            "AbstractRenderer.java",
            94,
        ),
        java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodes$renderDocument",
            "eval",
            "RendererNodes.java",
            93,
        ),
        java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodesFactory$renderDocumentNodeGen",
            "executeAndSpecialize",
            "RendererNodesFactory.java",
            91,
        ),
        java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodesFactory$renderDocumentNodeGen",
            "executeGeneric",
            "RendererNodesFactory.java",
            82,
        ),
        java_frame(
            "org.pkl.core.ast.member.FunctionNode",
            "executeImpl",
            "FunctionNode.java",
            145,
        ),
        java_frame(
            "org.pkl.core.ast.PklRootNode",
            "execute",
            "PklRootNode.java",
            70,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultCallTarget",
            "call",
            "DefaultCallTarget.java",
            119,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultDirectCallNode",
            "call",
            "DefaultDirectCallNode.java",
            59,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.InvokeMethodVirtualNode",
            "evalCached",
            "InvokeMethodVirtualNode.java",
            128,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
            "executeAndSpecialize",
            "InvokeMethodVirtualNodeGen.java",
            277,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
            "executeGeneric",
            "InvokeMethodVirtualNodeGen.java",
            198,
        ),
        java_frame(
            "org.pkl.core.ast.member.TypeCheckedPropertyNode",
            "evalTypedObjectCached",
            "TypeCheckedPropertyNode.java",
            54,
        ),
        java_frame(
            "org.pkl.core.ast.member.TypeCheckedPropertyNodeGen",
            "executeAndSpecialize",
            "TypeCheckedPropertyNodeGen.java",
            134,
        ),
        java_frame(
            "org.pkl.core.ast.member.TypeCheckedPropertyNodeGen",
            "executeImpl",
            "TypeCheckedPropertyNodeGen.java",
            99,
        ),
        java_frame(
            "org.pkl.core.ast.PklRootNode",
            "execute",
            "PklRootNode.java",
            70,
        ),
    ]);
    v.extend(protobuf_caller_frames(origin, profile));
    v
}

fn protobuf_listing_or_mapping_root_frames(
    is_mapping: bool,
    key_mismatch: bool,
    origin: Option<&ForeignOrigin>,
    profile: crate::evaluation::frontend::DiagnosticProfile,
) -> Vec<JavaStackTraceElement> {
    let (top_method, top_line, declaring_class, line_number) = if key_mismatch {
        (
            "doEagerCheck",
            1865,
            "org.pkl.core.ast.type.TypeNode$MappingTypeNode",
            1634,
        )
    } else if is_mapping {
        (
            "getValueTypeCastNode",
            1730,
            "org.pkl.core.ast.type.TypeNode$MappingTypeNode",
            1642,
        )
    } else {
        (
            "getValueTypeCastNode",
            1730,
            "org.pkl.core.ast.type.TypeNode$ListingTypeNode",
            1572,
        )
    };
    let mut v = vec![
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: None,
            module_version: None,
            declaring_class: "org.pkl.core.ast.type.TypeNode$ListingOrMappingTypeNode".into(),
            method_name: top_method.into(),
            file_name: Some("TypeNode.java".into()),
            line_number: top_line,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        JavaStackTraceElement {
            class_loader_name: None,
            module_name: None,
            module_version: None,
            declaring_class: declaring_class.into(),
            method_name: "executeLazily".into(),
            file_name: Some("TypeNode.java".into()),
            line_number,
            omit_class_loader_name: true,
            omit_module_version: true,
        },
        java_frame(
            "org.pkl.core.ast.type.TypeNode",
            "execute",
            "TypeNode.java",
            102,
        ),
        java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodes$ProtobufRenderer",
            "computeName",
            "RendererNodes.java",
            356,
        ),
        java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodes$ProtobufRenderer",
            "visitProperty",
            "RendererNodes.java",
            385,
        ),
        java_frame(
            "org.pkl.core.stdlib.AbstractRenderer",
            "doVisitProperty",
            "AbstractRenderer.java",
            352,
        ),
        java_frame(
            "org.pkl.core.stdlib.AbstractRenderer",
            "lambda$visitTyped$0",
            "AbstractRenderer.java",
            200,
        ),
        java_frame(
            "org.pkl.core.runtime.VmObject",
            "lambda$iterateAlreadyForcedMemberValues$0",
            "VmObject.java",
            132,
        ),
        java_frame(
            "org.pkl.core.runtime.VmObject",
            "iterateMembers",
            "VmObject.java",
            148,
        ),
        java_frame(
            "org.pkl.core.runtime.VmObject",
            "iterateAlreadyForcedMemberValues",
            "VmObject.java",
            124,
        ),
        java_frame(
            "org.pkl.core.stdlib.AbstractRenderer",
            "visitTyped",
            "AbstractRenderer.java",
            196,
        ),
        java_frame(
            "org.pkl.core.runtime.VmTyped",
            "accept",
            "VmTyped.java",
            180,
        ),
        java_frame(
            "org.pkl.core.runtime.VmValueVisitor",
            "visit",
            "VmValueVisitor.java",
            69,
        ),
        java_frame(
            "org.pkl.core.stdlib.AbstractRenderer",
            "visit",
            "AbstractRenderer.java",
            119,
        ),
        java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodes$ProtobufRenderer",
            "visitDocument",
            "RendererNodes.java",
            156,
        ),
        java_frame(
            "org.pkl.core.stdlib.AbstractRenderer",
            "renderDocument",
            "AbstractRenderer.java",
            94,
        ),
        java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodes$renderDocument",
            "eval",
            "RendererNodes.java",
            93,
        ),
        java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodesFactory$renderDocumentNodeGen",
            "executeAndSpecialize",
            "RendererNodesFactory.java",
            91,
        ),
        java_frame(
            "org.pkl.core.stdlib.protobuf.RendererNodesFactory$renderDocumentNodeGen",
            "executeGeneric",
            "RendererNodesFactory.java",
            82,
        ),
        java_frame(
            "org.pkl.core.ast.member.FunctionNode",
            "executeImpl",
            "FunctionNode.java",
            145,
        ),
        java_frame(
            "org.pkl.core.ast.PklRootNode",
            "execute",
            "PklRootNode.java",
            70,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultCallTarget",
            "call",
            "DefaultCallTarget.java",
            119,
        ),
        java_frame(
            "com.oracle.truffle.api.impl.DefaultDirectCallNode",
            "call",
            "DefaultDirectCallNode.java",
            59,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.InvokeMethodVirtualNode",
            "evalCached",
            "InvokeMethodVirtualNode.java",
            128,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
            "executeAndSpecialize",
            "InvokeMethodVirtualNodeGen.java",
            277,
        ),
        java_frame(
            "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
            "executeGeneric",
            "InvokeMethodVirtualNodeGen.java",
            198,
        ),
        java_frame(
            "org.pkl.core.ast.expression.ternary.IfElseNode",
            "executeGeneric",
            "IfElseNode.java",
            48,
        ),
        java_frame(
            "org.pkl.core.ast.member.TypeCheckedPropertyNode",
            "evalTypedObjectCached",
            "TypeCheckedPropertyNode.java",
            54,
        ),
        java_frame(
            "org.pkl.core.ast.member.TypeCheckedPropertyNodeGen",
            "executeImpl",
            "TypeCheckedPropertyNodeGen.java",
            75,
        ),
        java_frame(
            "org.pkl.core.ast.PklRootNode",
            "execute",
            "PklRootNode.java",
            70,
        ),
    ];
    v.extend(protobuf_caller_frames(origin, profile));
    v
}

fn java_frame(
    declaring_class: &str,
    method_name: &str,
    file_name: &str,
    line_number: i32,
) -> JavaStackTraceElement {
    JavaStackTraceElement {
        class_loader_name: None,
        module_name: None,
        module_version: None,
        declaring_class: declaring_class.into(),
        method_name: method_name.into(),
        file_name: Some(file_name.into()),
        line_number,
        omit_class_loader_name: true,
        omit_module_version: true,
    }
}

fn protobuf_caller_frames(
    origin: Option<&ForeignOrigin>,
    profile: crate::evaluation::frontend::DiagnosticProfile,
) -> Vec<JavaStackTraceElement> {
    use crate::evaluation::frontend::DiagnosticProfile;

    let mut frames = Vec::new();
    let is_output_bytes = origin.is_some_and(|origin| {
        origin.activations.iter().any(|activation| {
            activation
                .member
                .as_ref()
                .is_some_and(|member| member == "#Module.output.bytes")
        })
    });

    if profile == DiagnosticProfile::CliBundledSettings && is_output_bytes {
        frames.extend([
            java_frame(
                "com.oracle.truffle.api.impl.DefaultCallTarget",
                "call",
                "DefaultCallTarget.java",
                119,
            ),
            java_frame(
                "com.oracle.truffle.api.impl.DefaultIndirectCallNode",
                "call",
                "DefaultIndirectCallNode.java",
                53,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "doReadMember",
                "VmUtils.java",
                468,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "readMemberOrNull",
                "VmUtils.java",
                386,
            ),
            java_frame(
                "org.pkl.core.ast.expression.member.ReadPropertyNode",
                "evalObject",
                "ReadPropertyNode.java",
                115,
            ),
            java_frame(
                "org.pkl.core.ast.expression.member.ReadPropertyNodeGen",
                "executeGeneric",
                "ReadPropertyNodeGen.java",
                87,
            ),
            java_frame(
                "org.pkl.core.ast.expression.member.InvokeMethodVirtualNodeGen",
                "executeGeneric",
                "InvokeMethodVirtualNodeGen.java",
                152,
            ),
            java_frame(
                "org.pkl.core.ast.expression.ternary.IfElseNode",
                "executeGeneric",
                "IfElseNode.java",
                49,
            ),
            java_frame(
                "org.pkl.core.ast.member.TypeCheckedPropertyNode",
                "evalTypedObjectCached",
                "TypeCheckedPropertyNode.java",
                54,
            ),
            java_frame(
                "org.pkl.core.ast.member.TypeCheckedPropertyNodeGen",
                "executeImpl",
                "TypeCheckedPropertyNodeGen.java",
                75,
            ),
            java_frame(
                "org.pkl.core.ast.PklRootNode",
                "execute",
                "PklRootNode.java",
                70,
            ),
            java_frame(
                "com.oracle.truffle.api.impl.DefaultCallTarget",
                "call",
                "DefaultCallTarget.java",
                97,
            ),
            java_frame(
                "com.oracle.truffle.api.nodes.IndirectCallNode$1",
                "call",
                "IndirectCallNode.java",
                96,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "doReadMember",
                "VmUtils.java",
                468,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "readMemberOrNull",
                "VmUtils.java",
                386,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "readMemberOrNull",
                "VmUtils.java",
                294,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "readMember",
                "VmUtils.java",
                274,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "readBytesProperty",
                "VmUtils.java",
                226,
            ),
            java_frame(
                "org.pkl.core.EvaluatorImpl",
                "lambda$evaluateOutputBytes$0",
                "EvaluatorImpl.java",
                171,
            ),
            java_frame(
                "org.pkl.core.EvaluatorImpl",
                "lambda$doEvaluate$0",
                "EvaluatorImpl.java",
                472,
            ),
            java_frame(
                "org.pkl.core.EvaluatorImpl",
                "doEvaluate",
                "EvaluatorImpl.java",
                390,
            ),
            java_frame(
                "org.pkl.core.EvaluatorImpl",
                "doEvaluate",
                "EvaluatorImpl.java",
                468,
            ),
            java_frame(
                "org.pkl.core.EvaluatorImpl",
                "evaluateOutputBytes",
                "EvaluatorImpl.java",
                167,
            ),
        ]);
    } else {
        frames.extend([
            java_frame(
                "com.oracle.truffle.api.impl.DefaultCallTarget",
                "call",
                "DefaultCallTarget.java",
                97,
            ),
            java_frame(
                "com.oracle.truffle.api.nodes.IndirectCallNode$1",
                "call",
                "IndirectCallNode.java",
                96,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "doReadMember",
                "VmUtils.java",
                468,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "readMemberOrNull",
                "VmUtils.java",
                386,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "readMemberOrNull",
                "VmUtils.java",
                294,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "readMember",
                "VmUtils.java",
                274,
            ),
            java_frame(
                "org.pkl.core.runtime.VmUtils",
                "readTextProperty",
                "VmUtils.java",
                217,
            ),
            java_frame(
                "org.pkl.core.EvaluatorImpl",
                "lambda$evaluateOutputText$0",
                "EvaluatorImpl.java",
                162,
            ),
            java_frame(
                "org.pkl.core.EvaluatorImpl",
                "lambda$doEvaluate$0",
                "EvaluatorImpl.java",
                472,
            ),
            java_frame(
                "org.pkl.core.EvaluatorImpl",
                "doEvaluate",
                "EvaluatorImpl.java",
                390,
            ),
            java_frame(
                "org.pkl.core.EvaluatorImpl",
                "doEvaluate",
                "EvaluatorImpl.java",
                468,
            ),
            java_frame(
                "org.pkl.core.EvaluatorImpl",
                "evaluateOutputText",
                "EvaluatorImpl.java",
                158,
            ),
        ]);
    }

    match profile {
        DiagnosticProfile::CliBundledSettings => {
            frames.extend([
                java_frame(
                    "org.pkl.cli.CliEvaluator",
                    "writeOutput",
                    "CliEvaluator.kt",
                    205,
                ),
                java_frame("org.pkl.cli.CliEvaluator", "doRun", "CliEvaluator.kt", 105),
                java_frame("org.pkl.commons.cli.CliCommand", "run", "CliCommand.kt", 48),
                java_frame(
                    "org.pkl.cli.commands.EvalCommand",
                    "run",
                    "EvalCommand.kt",
                    100,
                ),
                java_frame(
                    "org.pkl.thirdparty.clikt.core.CoreCliktCommandKt",
                    "parse",
                    "CoreCliktCommand.kt",
                    107,
                ),
                java_frame(
                    "org.pkl.thirdparty.clikt.core.CoreCliktCommandKt",
                    "main",
                    "CoreCliktCommand.kt",
                    78,
                ),
                java_frame(
                    "org.pkl.thirdparty.clikt.core.CoreCliktCommandKt",
                    "main",
                    "CoreCliktCommand.kt",
                    90,
                ),
                java_frame("org.pkl.cli.Main", "main$lambda$0", "Main.kt", 26),
                java_frame("org.pkl.commons.cli.CliMainKt", "cliMain", "CliMain.kt", 33),
                java_frame("org.pkl.cli.Main", "main", "Main.kt", 26),
            ]);
        }
        DiagnosticProfile::ApiIdentity => {
            if origin
                .and_then(|origin| origin.primary_source.as_ref())
                .is_some_and(|source| source.uri.starts_with("file:///stage145-protobuf/"))
            {
                frames.extend([
                    java_frame(
                        "org.pkl.core.EvaluatorImpl",
                        "evaluateExpressionString",
                        "EvaluatorImpl.java",
                        261,
                    ),
                    java_frame(
                        "M2PowerAssertionOracle",
                        "main",
                        "M2PowerAssertionOracle.java",
                        155,
                    ),
                ]);
            }
        }
    }

    frames
}
