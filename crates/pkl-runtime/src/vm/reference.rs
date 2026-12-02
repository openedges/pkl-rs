//! Deferred references use declaration types without executing referent bodies.
use super::*;
use crate::heap::{CollectionKind, CollectionMember, CollectionMemberKind};

pub(crate) const DOMAIN_ID: usize = usize::MAX;
pub(crate) const MODULE_ID: usize = usize::MAX - 3;
pub(crate) const ACCESS_ID: usize = usize::MAX - 1;

#[derive(Clone, Debug)]
pub struct Reference {
    pub domain: Value,
    pub data: Value,
    pub path: Vec<Value>,
    pub referent: TypeCheck,
    pub classes: Vec<ObjectId>,
    pub forced: bool,
}
enum Candidate {
    Type(TypeCheck),
    Unavailable,
    ExternalMember,
    Pending,
}

#[derive(Clone, Debug)]
pub struct NativeFunction {
    pub receiver: Value,
    pub name: Arc<str>,
}

pub(crate) fn base_type(name: &str) -> Option<TypeCheck> {
    Some(match name {
        "Class" | "TypeAlias" => TypeCheck::MetaClass(name.into()),
        "Function" | "Function0" | "Function1" | "Function2" | "Function3" | "Function4"
        | "Function5" => TypeCheck::Function {
            parameters: name
                .strip_prefix("Function")
                .and_then(|n| n.parse::<usize>().ok())
                .map(|n| vec![TypeCheck::Unknown; n]),
            result: Box::new(TypeCheck::Unknown),
            syntax: false,
            parameterized: false,
        },
        "Pair" => TypeCheck::Pair {
            arguments: Vec::new(),
        },
        "Any" => TypeCheck::Any,
        "Null" => TypeCheck::Null,
        "Boolean" => TypeCheck::Boolean,
        "Int" => TypeCheck::Int,
        "Float" => TypeCheck::Float,
        "Duration" => TypeCheck::Duration,
        "Number" => TypeCheck::Number,
        "String" => TypeCheck::String,
        "Bytes" => TypeCheck::Bytes,
        "Dynamic" => TypeCheck::Collection(CollectionKind::Dynamic),
        "Listing" => TypeCheck::Collection(CollectionKind::Listing),
        "Mapping" => TypeCheck::Collection(CollectionKind::Mapping),
        "List" => TypeCheck::Collection(CollectionKind::List),
        "Map" => TypeCheck::Collection(CollectionKind::Map),
        "Set" => TypeCheck::Collection(CollectionKind::Set),
        "Collection" => TypeCheck::CollectionBase {
            arguments: Vec::new(),
        },
        _ => return super::classes::named_type(name),
    })
}

pub(crate) fn type_name(ty: &TypeCheck, module: &PklString) -> PklString {
    type_name_value(ty, module)
}

pub(crate) fn type_name_value<'a>(ty: &'a TypeCheck, module: &PklString) -> PklString {
    const MAX_TYPE_NAME_DISPLAY_BYTES: usize = 1024 * 1024;
    enum Part<'a> {
        Type(&'a TypeCheck),
        Text(String),
    }
    let mut output = crate::pkl_string::PklStringBuilder::default();
    let mut written_bytes = 0usize;
    let mut pending = vec![Part::Type(ty)];
    while let Some(part) = pending.pop() {
        if written_bytes >= MAX_TYPE_NAME_DISPLAY_BYTES {
            output.push_str("...");
            break;
        }
        let ty = match part {
            Part::Text(text) => {
                let before = output.len_bytes_approx();
                output.push_str(&text);
                written_bytes =
                    written_bytes.saturating_add(output.len_bytes_approx().saturating_sub(before));
                continue;
            }
            Part::Type(ty) => ty.resolved(),
        };
        let mut sequence = Vec::new();
        let mut list = |types: Vec<&'a TypeCheck>, separator: &str| {
            for (index, ty) in types.into_iter().enumerate() {
                if index != 0 {
                    sequence.push(Part::Text(separator.to_owned()));
                }
                sequence.push(Part::Type(ty));
            }
        };
        let before = output.len_bytes_approx();
        match ty {
            TypeCheck::Unknown => output.push_str("unknown"),
            TypeCheck::NamedAlias {
                name,
                arguments,
                default_origin,
                ..
            } => {
                let module = default_origin
                    .as_ref()
                    .and_then(|frame| frame.source.as_ref())
                    .map_or(module, |source| &source.module_name);
                output.push_value(module);
                output.push('#');
                output.push_value(name);
                if !arguments.is_empty() {
                    output.push('<');
                    list(arguments.iter().collect(), ", ");
                    sequence.push(Part::Text(">".into()));
                }
            }
            TypeCheck::Function {
                parameters,
                result,
                syntax,
                parameterized,
            } => {
                let args: Vec<_> = parameters.iter().flatten().collect();
                if *syntax || (*parameterized && parameters.is_some()) {
                    output.push('(');
                    list(args, ", ");
                    sequence.push(Part::Text(") -> ".into()));
                    sequence.push(Part::Type(result));
                } else if *parameterized {
                    output.push_str("Function<");
                    list(vec![result.as_ref()], ", ");
                    sequence.push(Part::Text(">".into()));
                } else {
                    output.push_value(&super::type_name_value(ty, module));
                }
            }
            TypeCheck::VarArgs { element, .. } => {
                output.push_str("VarArgs<");
                list(vec![element], ", ");
                sequence.push(Part::Text(">".into()));
            }
            TypeCheck::RefDomain => output.push_str("pkl.ref#AbstractDomain"),
            TypeCheck::Reference { domain, referent } => {
                output.push_str("pkl.ref#Reference<");
                list(vec![domain, referent], ", ");
                sequence.push(Part::Text(">".into()));
            }
            TypeCheck::Class { id: MODULE_ID, .. } => {
                output.push_value(&crate::heap::display_class_name(module, "ModuleClass"));
            }
            TypeCheck::Class { id: ACCESS_ID, .. } => output.push_str("pkl.ref#Access"),
            TypeCheck::Class {
                id,
                name,
                module: declaring_module,
            } => {
                if super::builtins::name(*id).is_some()
                    || super::classes::base_class_name(*id).is_some()
                {
                    output.push_value(name);
                } else {
                    output.push_value(&crate::heap::display_class_name(
                        declaring_module.as_ref().unwrap_or(module),
                        name,
                    ));
                }
            }
            TypeCheck::Union { types, .. } => list(types.iter().collect(), " | "),
            TypeCheck::Nullable(inner) => {
                sequence.push(Part::Type(inner));
                sequence.push(Part::Text("?".into()));
            }
            TypeCheck::Alias(inner)
            | TypeCheck::GenericAlias(inner)
            | TypeCheck::Constrained { base: inner, .. } => sequence.push(Part::Type(inner)),
            TypeCheck::ParameterizedCollection { kind, arguments } => {
                output.push_str(&format!("{kind:?}<"));
                list(arguments.iter().map(|(ty, _)| ty).collect(), ", ");
                sequence.push(Part::Text(">".into()));
            }
            TypeCheck::Collection(kind) => output.push_str(&format!("{kind:?}")),
            TypeCheck::Pair { arguments } => {
                output.push_str("Pair");
                if !arguments.is_empty() {
                    output.push('<');
                    list(arguments.iter().map(|(t, _)| t).collect(), ", ");
                    sequence.push(Part::Text(">".into()));
                }
            }
            TypeCheck::CollectionBase { arguments } => {
                output.push_str("Collection");
                if !arguments.is_empty() {
                    output.push('<');
                    list(arguments.iter().map(|(ty, _)| ty).collect(), ", ");
                    sequence.push(Part::Text(">".into()));
                }
            }
            TypeCheck::StringLiteral(value) => {
                output.push('"');
                output.push_value(value);
                output.push('"');
            }
            TypeCheck::ClassType(inner) => {
                output.push_str("Class<");
                sequence.push(Part::Type(inner));
                sequence.push(Part::Text(">".into()));
            }
            TypeCheck::Parameter { name, .. } | TypeCheck::MethodParameter { name, .. } => {
                output.push_value(name)
            }
            _ => output.push_value(&super::type_name_value(ty, module)),
        }
        written_bytes =
            written_bytes.saturating_add(output.len_bytes_approx().saturating_sub(before));
        pending.extend(sequence.into_iter().rev());
    }
    output.finish()
}

/// Fold an immutable metadata DAG in postorder without using the native stack.
/// Pointer keys are local traversal identities, never exported type identities.
fn fold_metadata<T: Clone>(
    root: &TypeCheck,
    children: impl Fn(&TypeCheck) -> Vec<&TypeCheck>,
    mut fold: impl FnMut(&TypeCheck, Vec<T>) -> T,
) -> T {
    let mut values: BTreeMap<usize, T> = BTreeMap::new();
    let mut pending = vec![(root, false)];
    while let Some((ty, ready)) = pending.pop() {
        let ty = ty.resolved();
        let key = ty as *const TypeCheck as usize;
        if values.contains_key(&key) {
            continue;
        }
        let children = children(ty);
        if !ready {
            pending.push((ty, true));
            pending.extend(children.into_iter().rev().map(|child| (child, false)));
        } else {
            let args = children
                .into_iter()
                .map(|child| values[&(child.resolved() as *const TypeCheck as usize)].clone())
                .collect();
            values.insert(key, fold(ty, args));
        }
    }
    values
        .remove(&(root.resolved() as *const TypeCheck as usize))
        .expect("metadata root")
}

/// Reify any `TypeCheck::MethodParameter` references using captured
/// `Environment.method_type_arguments` so Reference construction and
/// type-checking inspect concrete referent/domain types.
pub(crate) fn reify_method_params(ty: &TypeCheck, env: &Environment) -> TypeCheck {
    fn go(ty: &TypeCheck, env: &Environment, depth: usize) -> TypeCheck {
        if depth > 64 {
            return TypeCheck::Unknown;
        }
        match ty.resolved() {
            TypeCheck::MethodParameter { block, index, .. } => {
                if let Some(arg) = env.method_type_arguments.get(&(*block, *index)) {
                    let arg_env = arg.environment.as_deref().unwrap_or(env);
                    go(&arg.ty, arg_env, depth + 1)
                } else {
                    TypeCheck::Unknown
                }
            }
            TypeCheck::Nullable(inner) => {
                TypeCheck::Nullable(Box::new(go(inner, env, depth + 1))).shared()
            }
            TypeCheck::Alias(inner) => {
                TypeCheck::Alias(Box::new(go(inner, env, depth + 1))).shared()
            }
            TypeCheck::GenericAlias(inner) => {
                TypeCheck::GenericAlias(Box::new(go(inner, env, depth + 1))).shared()
            }
            TypeCheck::NamedAlias {
                declaration,
                default_origin,
                name,
                arguments,
                expanded,
            } => TypeCheck::NamedAlias {
                declaration: *declaration,
                default_origin: default_origin.clone(),
                name: name.clone(),
                arguments: arguments
                    .iter()
                    .map(|arg| go(arg, env, depth + 1))
                    .collect(),
                expanded: Box::new(go(expanded, env, depth + 1)),
            }
            .shared(),
            TypeCheck::Constrained {
                base,
                base_span,
                constraints,
            } => TypeCheck::Constrained {
                base: Box::new(go(base, env, depth + 1)),
                base_span: *base_span,
                constraints: constraints.clone(),
            }
            .shared(),
            TypeCheck::Union {
                string_literals,
                types,
                spans,
                labels,
                default,
            } => TypeCheck::Union {
                string_literals: *string_literals,
                types: types.iter().map(|t| go(t, env, depth + 1)).collect(),
                spans: spans.clone(),
                labels: labels.clone(),
                default: *default,
            }
            .shared(),
            TypeCheck::ParameterizedCollection { kind, arguments } => {
                TypeCheck::ParameterizedCollection {
                    kind: *kind,
                    arguments: arguments
                        .iter()
                        .map(|(t, span)| (go(t, env, depth + 1), *span))
                        .collect(),
                }
                .shared()
            }
            TypeCheck::Pair { arguments } if !arguments.is_empty() => TypeCheck::Pair {
                arguments: arguments
                    .iter()
                    .map(|(t, span)| (go(t, env, depth + 1), *span))
                    .collect(),
            }
            .shared(),
            TypeCheck::CollectionBase { arguments } if !arguments.is_empty() => {
                TypeCheck::CollectionBase {
                    arguments: arguments
                        .iter()
                        .map(|(t, span)| (go(t, env, depth + 1), *span))
                        .collect(),
                }
                .shared()
            }
            TypeCheck::Function {
                parameters,
                result,
                syntax,
                parameterized,
            } => TypeCheck::Function {
                parameters: parameters
                    .as_ref()
                    .map(|ps| ps.iter().map(|t| go(t, env, depth + 1)).collect()),
                result: Box::new(go(result, env, depth + 1)),
                syntax: *syntax,
                parameterized: *parameterized,
            }
            .shared(),
            TypeCheck::VarArgs { element, span } => TypeCheck::VarArgs {
                element: Box::new(go(element, env, depth + 1)),
                span: *span,
            }
            .shared(),
            TypeCheck::ClassType(inner) => {
                TypeCheck::ClassType(Box::new(go(inner, env, depth + 1))).shared()
            }
            TypeCheck::Reference { domain, referent } => TypeCheck::Reference {
                domain: Box::new(go(domain, env, depth + 1)),
                referent: Box::new(go(referent, env, depth + 1)),
            }
            .shared(),
            _ => ty.clone(),
        }
    }
    go(ty, env, 0)
}

/// Java exports nullable types as flattened unions and erases constraints.
/// Pkl 0.33.0 preserves bare unparameterized collection/pair/function types
/// without expanding them to `<unknown>`.
pub(crate) fn normalize(ty: &TypeCheck, module: &PklString) -> TypeCheck {
    fold_metadata(
        ty,
        |ty| match ty {
            TypeCheck::NamedAlias {
                expanded: inner, ..
            }
            | TypeCheck::Alias(inner)
            | TypeCheck::GenericAlias(inner)
            | TypeCheck::Constrained { base: inner, .. }
            | TypeCheck::Nullable(inner) => vec![inner],
            TypeCheck::Union { types, .. } => types.iter().collect(),
            TypeCheck::ParameterizedCollection { arguments, .. }
            | TypeCheck::Pair { arguments }
            | TypeCheck::CollectionBase { arguments } => {
                arguments.iter().map(|(ty, _)| ty).collect()
            }
            TypeCheck::Function {
                parameters,
                result,
                syntax,
                parameterized,
            } if *syntax || *parameterized => parameters
                .iter()
                .flatten()
                .chain(std::iter::once(result.as_ref()))
                .collect(),
            TypeCheck::VarArgs { element, .. } => vec![element],
            TypeCheck::ClassType(inner) => vec![inner],
            TypeCheck::Reference { domain, referent } => vec![domain, referent],
            _ => Vec::new(),
        },
        |ty, mut args| {
            let normalized = match ty {
                TypeCheck::NonNull => TypeCheck::Any,
                TypeCheck::NamedAlias { .. }
                | TypeCheck::Alias(_)
                | TypeCheck::GenericAlias(_)
                | TypeCheck::Constrained { .. } => args.pop().expect("expanded type"),
                TypeCheck::ClassType(_) => {
                    TypeCheck::ClassType(Box::new(args.pop().expect("ClassType inner")))
                }
                TypeCheck::Nullable(_) => {
                    args.push(TypeCheck::Null);
                    union(args, module)
                }
                TypeCheck::Union { .. } => union(args, module),
                TypeCheck::Pair { .. } => TypeCheck::Pair {
                    arguments: args.into_iter().map(|ty| (ty, Span::new(0, 0))).collect(),
                },
                TypeCheck::CollectionBase { .. } => TypeCheck::CollectionBase {
                    arguments: args.into_iter().map(|ty| (ty, Span::new(0, 0))).collect(),
                },
                TypeCheck::ParameterizedCollection { kind, .. } => {
                    TypeCheck::ParameterizedCollection {
                        kind: *kind,
                        arguments: args.into_iter().map(|ty| (ty, Span::new(0, 0))).collect(),
                    }
                }
                TypeCheck::Function {
                    parameters,
                    syntax,
                    parameterized,
                    ..
                } if *syntax || *parameterized => {
                    let result = Box::new(args.pop().expect("function result"));
                    TypeCheck::Function {
                        parameters: parameters.as_ref().map(|_| args),
                        result,
                        syntax: false,
                        parameterized: true,
                    }
                }
                TypeCheck::VarArgs { .. } => TypeCheck::VarArgs {
                    element: Box::new(args.pop().expect("VarArgs element")),
                    span: Span::new(0, 0),
                },
                TypeCheck::Reference { .. } => {
                    let referent = Box::new(args.pop().expect("referent"));
                    let domain = Box::new(args.pop().expect("domain"));
                    TypeCheck::Reference { domain, referent }
                }
                ty => ty.clone(),
            };
            normalized.shared()
        },
    )
}
fn union(types: Vec<TypeCheck>, module: &PklString) -> TypeCheck {
    let mut result = Vec::new();
    for ty in types {
        if let TypeCheck::Union { types, .. } = ty.resolved() {
            result.extend(types.iter().cloned());
        } else {
            result.push(ty);
        }
    }
    if result
        .iter()
        .any(|ty| matches!(ty.resolved(), TypeCheck::Unknown))
    {
        return TypeCheck::Unknown;
    }
    if result
        .iter()
        .any(|ty| matches!(ty.resolved(), TypeCheck::Any))
    {
        return TypeCheck::Any;
    }
    result.sort_by(|a, b| {
        type_name_value(a, module)
            .encode_utf16()
            .cmp(type_name_value(b, module).encode_utf16())
    });
    result.dedup_by(|a, b| metadata_key(a) == metadata_key(b));
    if result.len() == 1 {
        return result.remove(0);
    }
    TypeCheck::Union {
        string_literals: false,
        types: result,
        spans: Vec::new(),
        labels: Vec::new(),
        default: None,
    }
    .shared()
}

/// Equality/hash identity of exported PType metadata, separate from checking
/// equivalence. Arrow types retain nested aliases and exact constraint source.
/// Interned postorder records avoid recursively escaping nested keys or expanding
/// shared argument DAGs. Local pointer identities do not enter this encoding.
pub(crate) fn metadata_key(ty: &TypeCheck) -> String {
    let mut interned = BTreeMap::new();
    let mut records = Vec::new();
    let root = fold_metadata(
        ty,
        |ty| match ty {
            TypeCheck::NamedAlias { arguments, .. } => arguments.iter().collect(),
            TypeCheck::Alias(inner)
            | TypeCheck::GenericAlias(inner)
            | TypeCheck::Nullable(inner)
            | TypeCheck::Constrained { base: inner, .. } => vec![inner],
            TypeCheck::Function {
                parameters, result, ..
            } => parameters
                .iter()
                .flatten()
                .chain(std::iter::once(result.as_ref()))
                .collect(),
            TypeCheck::Union { types, .. } => types.iter().collect(),
            TypeCheck::ParameterizedCollection { arguments, .. }
            | TypeCheck::Pair { arguments }
            | TypeCheck::CollectionBase { arguments } => {
                arguments.iter().map(|(ty, _)| ty).collect()
            }
            TypeCheck::VarArgs { element, .. } => vec![element],
            TypeCheck::ClassType(inner) => vec![inner],
            TypeCheck::Reference { domain, referent } => vec![domain, referent],
            _ => Vec::new(),
        },
        |ty, args: Vec<usize>| {
            let record = match ty {
                TypeCheck::Alias(_) | TypeCheck::GenericAlias(_) => return args[0],
                TypeCheck::NamedAlias { declaration, .. } => {
                    format!("alias:{declaration}:{args:?}")
                }
                TypeCheck::Function {
                    parameters,
                    syntax,
                    parameterized,
                    ..
                } => format!(
                    "function:{}:{:?}:{args:?}",
                    *syntax || *parameterized,
                    parameters.as_ref().map(Vec::len)
                ),
                TypeCheck::Constrained { constraints, .. } => format!(
                    "constraint:{}:{:?}",
                    args[0],
                    constraints
                        .iter()
                        .map(|c| c.source.original().encode_utf16().collect::<Vec<_>>())
                        .collect::<Vec<_>>()
                ),
                TypeCheck::Nullable(_) => format!("nullable:{}", args[0]),
                TypeCheck::ClassType(_) => format!("classtype:{}", args[0]),
                TypeCheck::Union { .. } => format!("union:{args:?}"),
                TypeCheck::ParameterizedCollection { kind, .. } => {
                    format!("collection:{kind:?}:{args:?}")
                }
                TypeCheck::Pair { .. } => format!("pair:{args:?}"),
                TypeCheck::CollectionBase { .. } => format!("collection:Collection:{args:?}"),
                TypeCheck::Reference { .. } => format!("reference:{args:?}"),
                TypeCheck::VarArgs { .. } => format!("varargs:{args:?}"),
                TypeCheck::StringLiteral(value) => {
                    format!("string:{:?}", value.encode_utf16().collect::<Vec<_>>())
                }
                other => format!("leaf:{other:?}"),
            };
            if let Some(index) = interned.get(&record) {
                return *index;
            }
            let index = records.len();
            records.push(record.clone());
            interned.insert(record, index);
            index
        },
    );
    format!("{root}:{records:?}")
}

pub(crate) fn is_subtype(a: &TypeCheck, b: &TypeCheck, heap: &Heap) -> bool {
    if matches!(a.resolved(), TypeCheck::Unknown)
        || matches!(b.resolved(), TypeCheck::Unknown | TypeCheck::Any)
    {
        return true;
    }
    if matches!(b.resolved(), TypeCheck::Nothing) {
        return false;
    }
    subtype(a, b, heap)
}
fn class_subtype(id: usize, other: usize, heap: &Heap) -> bool {
    if id == other {
        return true;
    }
    match (heap.find_class(id), heap.find_class(other)) {
        (Some(class), Some(expected)) => heap.is_subclass(class, expected),
        _ => false,
    }
}

fn subtype(a: &TypeCheck, b: &TypeCheck, heap: &Heap) -> bool {
    type Pair<'a> = (&'a TypeCheck, &'a TypeCheck);
    enum Task<'a> {
        Compare(Pair<'a>),
        Save((usize, usize)),
        Group {
            pairs: Vec<Pair<'a>>,
            next: usize,
            all: bool,
        },
        ResumeGroup {
            pairs: Vec<Pair<'a>>,
            next: usize,
            all: bool,
        },
        Union {
            left: &'a [TypeCheck],
            right: &'a [TypeCheck],
            next: usize,
        },
        ResumeUnion {
            left: &'a [TypeCheck],
            right: &'a [TypeCheck],
            next: usize,
        },
    }
    let mut memo = BTreeMap::new();
    let mut tasks = vec![Task::Compare((a, b))];
    let mut value = false;
    while let Some(task) = tasks.pop() {
        match task {
            Task::Save(key) => {
                memo.insert(key, value);
            }
            Task::Group { pairs, next, all } => {
                if next == pairs.len() {
                    value = all;
                    continue;
                }
                let pair = pairs[next];
                tasks.push(Task::ResumeGroup {
                    pairs,
                    next: next + 1,
                    all,
                });
                tasks.push(Task::Compare(pair));
            }
            Task::ResumeGroup { pairs, next, all } => {
                if value == all {
                    tasks.push(Task::Group { pairs, next, all });
                }
            }
            Task::Union { left, right, next } => {
                if next == left.len() {
                    value = true;
                    continue;
                }
                tasks.push(Task::ResumeUnion {
                    left,
                    right,
                    next: next + 1,
                });
                tasks.push(Task::Group {
                    pairs: right.iter().map(|b| (&left[next], b)).collect(),
                    next: 0,
                    all: false,
                });
            }
            Task::ResumeUnion { left, right, next } => {
                if value {
                    tasks.push(Task::Union { left, right, next });
                }
            }
            Task::Compare((a, b)) => {
                let (a, b) = (a.resolved(), b.resolved());
                let key = (
                    a as *const TypeCheck as usize,
                    b as *const TypeCheck as usize,
                );
                if let Some(cached) = memo.get(&key) {
                    value = *cached;
                    continue;
                }
                tasks.push(Task::Save(key));
                // These pairs have explicit recursive rules below. Rechecking
                // their complete structural equality at every depth would make
                // a covariant differing-leaf comparison quadratic.
                let structural = matches!(
                    (a, b),
                    (TypeCheck::Function { .. }, TypeCheck::Function { .. })
                        | (TypeCheck::Reference { .. }, TypeCheck::Reference { .. })
                        | (TypeCheck::Pair { .. }, TypeCheck::Pair { .. })
                        | (
                            TypeCheck::ParameterizedCollection { .. },
                            TypeCheck::ParameterizedCollection { .. }
                        )
                        | (
                            TypeCheck::CollectionBase { .. },
                            TypeCheck::CollectionBase { .. }
                        )
                        | (
                            TypeCheck::ParameterizedCollection { .. },
                            TypeCheck::CollectionBase { .. }
                        )
                        | (TypeCheck::ClassType(_), TypeCheck::ClassType(_))
                        | (TypeCheck::Union { .. }, TypeCheck::Union { .. })
                );
                if !structural && a.equivalent(b) {
                    value = true;
                    continue;
                }
                value = match (a, b) {
                    (TypeCheck::Unknown, _)
                    | (_, TypeCheck::Unknown)
                    | (TypeCheck::Nothing, _)
                    | (_, TypeCheck::Any) => true,
                    (TypeCheck::ClassType(inner_a), TypeCheck::ClassType(inner_b)) => {
                        tasks.push(Task::Group {
                            pairs: vec![(inner_a, inner_b)],
                            next: 0,
                            all: true,
                        });
                        continue;
                    }
                    (TypeCheck::ClassType(_), TypeCheck::MetaClass(name)) if name == "Class" => {
                        true
                    }
                    (TypeCheck::MetaClass(name), TypeCheck::ClassType(inner_b))
                        if name == "Class"
                            && matches!(
                                inner_b.resolved(),
                                TypeCheck::Any | TypeCheck::Unknown
                            ) =>
                    {
                        true
                    }
                    (
                        TypeCheck::IntegerAlias { name: a, .. },
                        TypeCheck::IntegerAlias { name: b, .. },
                    ) => match a.as_str() {
                        Some("Int8") => matches!(b.as_str(), Some("Int16" | "Int32")),
                        Some("Int16") => b.as_str() == Some("Int32"),
                        Some("UInt8") => {
                            matches!(
                                b.as_str(),
                                Some("Int16" | "Int32" | "UInt16" | "UInt32" | "UInt")
                            )
                        }
                        Some("UInt16") => matches!(b.as_str(), Some("Int32" | "UInt32" | "UInt")),
                        Some("UInt32") => b.as_str() == Some("UInt"),
                        _ => false,
                    },
                    (TypeCheck::IntegerAlias { .. }, TypeCheck::Int | TypeCheck::Number) => true,
                    (TypeCheck::Class { id, .. }, TypeCheck::RefDomain) => {
                        class_subtype(*id, DOMAIN_ID, heap)
                    }
                    (
                        TypeCheck::Reference {
                            domain: ad,
                            referent: at,
                        },
                        TypeCheck::Reference {
                            domain: bd,
                            referent: bt,
                        },
                    ) => {
                        tasks.push(Task::Group {
                            pairs: vec![(ad, bd), (at, bt)],
                            next: 0,
                            all: true,
                        });
                        continue;
                    }
                    (
                        TypeCheck::Function {
                            parameters: a,
                            result: ar,
                            syntax: a_syn,
                            parameterized: ap,
                        },
                        TypeCheck::Function {
                            parameters: b,
                            result: br,
                            syntax: b_syn,
                            parameterized: bp,
                        },
                    ) => {
                        let ap = *ap || *a_syn;
                        let bp = *bp || *b_syn;
                        if !bp {
                            // Unparameterized Function / FunctionN accepts matching
                            // arity or any FunctionN into Function.
                            match (a, b) {
                                (_, None) => true,
                                (Some(a), Some(b)) => a.len() == b.len(),
                                _ => false,
                            }
                        } else if !ap {
                            // Bare Function / FunctionN has omitted type args = Any:
                            // contravariant params are always satisfied by Any, and
                            // covariant result Any requires Any/Unknown target.
                            let ok_arity = match (a, b) {
                                (None, None) | (Some(_), None) => true,
                                (Some(a), Some(b)) => a.len() == b.len(),
                                _ => false,
                            };
                            ok_arity && matches!(br.resolved(), TypeCheck::Any | TypeCheck::Unknown)
                        } else {
                            let parameters = match (a, b) {
                                (None, None) | (Some(_), None) => Some(Vec::new()),
                                (Some(a), Some(b)) if a.len() == b.len() => {
                                    Some(a.iter().zip(b).map(|(a, b)| (b, a)).collect::<Vec<_>>())
                                }
                                _ => None,
                            };
                            if let Some(parameters) = parameters {
                                let mut pairs = vec![(ar.as_ref(), br.as_ref())];
                                pairs.extend(parameters);
                                tasks.push(Task::Group {
                                    pairs,
                                    next: 0,
                                    all: true,
                                });
                                continue;
                            }
                            false
                        }
                    }
                    (TypeCheck::Pair { arguments: a }, TypeCheck::Pair { arguments: b }) => {
                        if b.is_empty() {
                            true
                        } else if a.is_empty() {
                            b.iter().all(|(ty, _)| {
                                matches!(ty.resolved(), TypeCheck::Any | TypeCheck::Unknown)
                            })
                        } else if a.len() == b.len() {
                            tasks.push(Task::Group {
                                pairs: a.iter().zip(b).map(|((a, _), (b, _))| (a, b)).collect(),
                                next: 0,
                                all: true,
                            });
                            continue;
                        } else {
                            false
                        }
                    }
                    (TypeCheck::StringLiteral(_), TypeCheck::String)
                    | (TypeCheck::Int | TypeCheck::Float, TypeCheck::Number) => true,
                    (TypeCheck::Class { id, .. }, TypeCheck::Class { id: other, .. }) => {
                        class_subtype(*id, *other, heap)
                    }
                    (TypeCheck::Collection(a), TypeCheck::Collection(b)) => a == b,
                    (
                        TypeCheck::ParameterizedCollection { kind: a, .. },
                        TypeCheck::Collection(b),
                    ) => a == b,
                    (
                        TypeCheck::Collection(a),
                        TypeCheck::ParameterizedCollection {
                            kind: b,
                            arguments: ba,
                        },
                    ) => {
                        a == b
                            && ba.iter().all(|(ty, _)| {
                                matches!(ty.resolved(), TypeCheck::Any | TypeCheck::Unknown)
                            })
                    }
                    (
                        TypeCheck::Collection(CollectionKind::List | CollectionKind::Set),
                        TypeCheck::CollectionBase { arguments: ba },
                    ) => {
                        ba.is_empty()
                            || ba.iter().all(|(ty, _)| {
                                matches!(ty.resolved(), TypeCheck::Any | TypeCheck::Unknown)
                            })
                    }
                    (
                        TypeCheck::ParameterizedCollection {
                            kind: a,
                            arguments: aa,
                        },
                        TypeCheck::ParameterizedCollection {
                            kind: b,
                            arguments: ba,
                        },
                    ) => {
                        if a == b && aa.len() == ba.len() {
                            tasks.push(Task::Group {
                                pairs: aa.iter().zip(ba).map(|((a, _), (b, _))| (a, b)).collect(),
                                next: 0,
                                all: true,
                            });
                            continue;
                        }
                        false
                    }
                    (
                        TypeCheck::CollectionBase { arguments: aa },
                        TypeCheck::CollectionBase { arguments: ba },
                    )
                    | (
                        TypeCheck::ParameterizedCollection {
                            kind: CollectionKind::List | CollectionKind::Set,
                            arguments: aa,
                        },
                        TypeCheck::CollectionBase { arguments: ba },
                    ) => {
                        if ba.is_empty() {
                            true
                        } else if aa.is_empty() {
                            ba.iter().all(|(ty, _)| {
                                matches!(ty.resolved(), TypeCheck::Any | TypeCheck::Unknown)
                            })
                        } else if aa.len() == ba.len() {
                            tasks.push(Task::Group {
                                pairs: aa.iter().zip(ba).map(|((a, _), (b, _))| (a, b)).collect(),
                                next: 0,
                                all: true,
                            });
                            continue;
                        } else {
                            false
                        }
                    }
                    (TypeCheck::MethodParameter { .. }, _)
                    | (_, TypeCheck::MethodParameter { .. }) => true,
                    (
                        TypeCheck::Union { types: left, .. },
                        TypeCheck::Union { types: right, .. },
                    ) => {
                        tasks.push(Task::Union {
                            left,
                            right,
                            next: 0,
                        });
                        continue;
                    }
                    (TypeCheck::Union { types, .. }, b) => {
                        tasks.push(Task::Group {
                            pairs: types.iter().map(|a| (a, b)).collect(),
                            next: 0,
                            all: true,
                        });
                        continue;
                    }
                    (a, TypeCheck::Union { types, .. }) => {
                        tasks.push(Task::Group {
                            pairs: types.iter().map(|b| (a, b)).collect(),
                            next: 0,
                            all: false,
                        });
                        continue;
                    }
                    _ => false,
                };
            }
        }
    }
    value
}

impl Vm {
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn native_reference_method(&mut self, receiver: Value, name: &str) -> Value {
        Value::Function(self.heap.allocate_native_function(receiver, name))
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn reference_member(
        &mut self,
        id: ObjectId,
        name: &PklString,
        method: bool,
    ) -> Result<bool, RuntimeError> {
        if method && name == "ifNonNull" {
            // Any methods use the same inherited lookup as ordinary objects.
            return Ok(false);
        }
        if self.heap.get(id)?.ref_module() {
            let value = match (name.as_str(), method) {
                (Some("Reference"), true) => Value::Function(self.heap.allocate(Object {
                    function: Some(Function {
                        block: self.program.reference_constructor_block,
                        arity: 2,
                        method: true,
                        captured_this: Some(Value::Object(id)),
                    }),
                    ..Object::default()
                })),
                (Some("Reference"), false) => self.builtin_class(TypeCheck::Reference {
                    domain: Box::new(TypeCheck::Any),
                    referent: Box::new(TypeCheck::Any),
                }),
                (Some("AbstractDomain"), false) => self.builtin_class(TypeCheck::RefDomain),
                (Some("Access"), false) => self.builtin_class(TypeCheck::Class {
                    module: None,
                    id: ACCESS_ID,
                    name: "Access".into(),
                }),
                // Ordinary Module/Typed/Any members and missing-member
                // diagnostics fall through to standard object dispatch.
                _ => return Ok(false),
            };
            if !method {
                let cache_key = CacheKey {
                    entry: false,
                    owner: None,
                    name: name.clone(),
                    method: false,
                };
                self.heap
                    .get_mut(id)?
                    .complete_cache(cache_key, value.clone());
            }
            self.stack.push(value);
            return Ok(true);
        }
        if self.heap.get(id)?.reference().is_none() {
            return Ok(false);
        }
        let value = if method {
            match name.as_str() {
                Some("getDomain" | "getData" | "getPath" | "toString") => self
                    .native_reference_method(
                        Value::Object(id),
                        name.as_str().expect("recognized Reference method"),
                    ),
                _ => {
                    return Err(self.builtin_member_error("pkl.ref#Reference", name, true));
                }
            }
        } else {
            // Keep the original operand below any declaration-resolution
            // continuation. A suspended lookup retries this instruction;
            // it must not rebuild or force the referent value.
            self.stack.push(Value::Object(id));
            let Some(value) = self.reference_access(id, Some(name), None)? else {
                return Ok(true);
            };
            self.pop()?;
            value
        };
        self.stack.push(value);
        Ok(true)
    }

    fn collect_reference_classes(&self, ty: &TypeCheck) -> Vec<ObjectId> {
        let mut classes = Vec::new();
        let mut seen_ids = BTreeSet::new();
        let mut stack = vec![ty];
        while let Some(current) = stack.pop() {
            let current = current.resolved();
            match current {
                TypeCheck::Class { id, .. } => {
                    if seen_ids.insert(*id)
                        && let Some(class_obj) = self.heap.find_class(*id)
                    {
                        classes.push(class_obj);
                    }
                }
                TypeCheck::Nullable(inner)
                | TypeCheck::Alias(inner)
                | TypeCheck::GenericAlias(inner)
                | TypeCheck::Constrained { base: inner, .. }
                | TypeCheck::ClassType(inner)
                | TypeCheck::VarArgs { element: inner, .. } => stack.push(inner),
                TypeCheck::NamedAlias {
                    arguments,
                    expanded,
                    ..
                } => {
                    stack.push(expanded);
                    stack.extend(arguments.iter());
                }
                TypeCheck::Union { types, .. } => stack.extend(types.iter()),
                TypeCheck::ParameterizedCollection { arguments, .. }
                | TypeCheck::Pair { arguments }
                | TypeCheck::CollectionBase { arguments } => {
                    stack.extend(arguments.iter().map(|(t, _)| t));
                }
                TypeCheck::Function {
                    parameters, result, ..
                } => {
                    stack.push(result);
                    if let Some(params) = parameters {
                        stack.extend(params.iter());
                    }
                }
                TypeCheck::Reference { domain, referent } => {
                    stack.push(domain);
                    stack.push(referent);
                }
                _ => {}
            }
        }
        classes
    }

    pub(super) fn step_make_reference(&mut self) -> Result<(), RuntimeError> {
        let data = self.pop()?;
        let domain = self.pop()?;
        let frame = self
            .frames
            .last()
            .ok_or_else(|| invalid("MakeReference outside frame"))?;
        let referent = if let Some(arg) = frame
            .environment
            .method_type_arguments
            .get(&(frame.block, 1))
        {
            let env = arg.environment.as_deref().unwrap_or(&frame.environment);
            let reified = reify_method_params(&arg.ty, env);
            normalize(&reified, &self.program.module_name)
        } else {
            TypeCheck::Unknown
        };
        let classes = self.collect_reference_classes(&referent);
        let reference = Reference {
            domain,
            data,
            path: Vec::new(),
            referent,
            classes,
            forced: false,
        };
        let object = self.heap.allocate(Object {
            cold: Some(Box::new(crate::heap::ObjectCold {
                reference: Some(Box::new(reference)),
                ..crate::heap::ObjectCold::default()
            })),
            ..Object::default()
        });
        self.stack.push(Value::Object(object));
        Ok(())
    }

    pub(super) fn invoke_reference_native(
        &mut self,
        native: NativeFunction,
        args: Vec<Value>,
    ) -> Result<(), RuntimeError> {
        let expected = 0;
        if args.len() != expected {
            let mut error = RuntimeError::new(
                ErrorKind::Type,
                super::expected_function_arguments_msg(expected, args.len()),
            );
            // Native inherited Any targets retain their declaration just like
            // ordinary FunctionNode calls. The resolved target, not the receiver
            // class or method spelling, determines this frame.
            if let Some(declaration) = any::native_declaration(&native.name) {
                error.frames.push(declaration);
            }
            return Err(error);
        }
        if native.name.as_ref() == "getClass" {
            let value = self.reference_get_class(&native.receiver)?;
            self.stack.push(value);
            return Ok(());
        }
        if native.name.as_ref() == "objectToString" {
            return self.begin_object_string(native.receiver.clone());
        }
        if native.name.as_ref() == "scalarToString" {
            let text = if self.is_set(&native.receiver) || self.is_list(&native.receiver) {
                crate::diagnostic_values::render_multiline(
                    &native.receiver,
                    &self.heap,
                    &self.program.module_name,
                )
            } else {
                match &native.receiver {
                    Value::TypeAlias(_)
                    | Value::Class(_)
                    | Value::Function(_)
                    | Value::Object(_) => crate::diagnostic_values::render_string(
                        &native.receiver,
                        &self.heap,
                        &self.program.module_name,
                        usize::MAX,
                    ),
                    value => scalar_string(value),
                }
            };
            let text = match text {
                Ok(text) => text,
                Err(mut error) => {
                    if error.foreign_exception.is_some()
                        && let Some(declaration) = any::native_declaration(&native.name)
                    {
                        error.frames.push(declaration);
                    }
                    return Err(error);
                }
            };
            self.stack.push(Value::string(text));
            return Ok(());
        }
        let id = native.receiver.as_object()?;
        let reference = self
            .heap
            .get(id)?
            .reference()
            .cloned()
            .ok_or_else(|| invalid("reference native receiver"))?;
        let value = match native.name.as_ref() {
            "getDomain" => reference.domain,
            "getData" => reference.data,
            "getPath" => self.reference_list(reference.path),
            "toString" => {
                self.render_reference(id)?;
                return Ok(());
            }
            _ => return Err(invalid("unknown reference native method")),
        };
        self.stack.push(value);
        Ok(())
    }

    pub(super) fn reference_get_class(&mut self, value: &Value) -> Result<Value, RuntimeError> {
        match classes::runtime_class(value, &self.heap)? {
            classes::RuntimeClass::Declared(class) => Ok(Value::Class(class)),
            classes::RuntimeClass::Builtin(classes::BuiltinClass::Function(Some(arity)))
                if arity > 5 =>
            {
                Err(RuntimeError::new(
                    ErrorKind::Host,
                    format!("Class `Function{arity}` does not exist."),
                ))
            }
            classes::RuntimeClass::Builtin(key) => {
                Ok(Value::Class(self.canonical_builtin_class(key)))
            }
        }
    }

    pub(super) fn render_reference(&mut self, id: ObjectId) -> Result<(), RuntimeError> {
        let function = self.heap.allocate(Object {
            function: Some(Function {
                block: self.program.reference_render_block,
                arity: 0,
                method: true,
                captured_this: None,
            }),
            environment: Environment {
                locals: vec![Value::Object(id)],
                ..Environment::default()
            },
            ..Object::default()
        });
        self.invoke_function(function, Vec::new(), true)
    }

    fn reference_list(&mut self, values: Vec<Value>) -> Value {
        if values.is_empty() {
            return Value::Object(self.empty_strict_collection(CollectionKind::List));
        }
        let mut object = Object {
            collection_kind: CollectionKind::List,
            length: values.len(),
            ..Object::default()
        };
        for (index, value) in values.into_iter().enumerate() {
            let name: PklString = format!("\0{index}").into();
            object.members.push(Member {
                flags: 0,
                entry: true,
                name: name.clone(),
                code: usize::MAX,
                local: false,
                method: false,
                ty: None,
                type_span: None,
                constant: false,
                fixed: false,
            });
            object.collection_members.push(CollectionMember {
                key: Value::Int((index as i64).into()),
                name: name.clone(),
                kind: CollectionMemberKind::Element,
            });
            object.complete_cache(
                CacheKey {
                    entry: true,
                    owner: None,
                    name,
                    method: false,
                },
                value,
            );
        }
        Value::Object(self.heap.allocate(object))
    }

    fn reference_access_value(
        &mut self,
        property: Option<&PklString>,
        key: Option<Value>,
    ) -> Value {
        let Value::Class(parent) = self.builtin_class(TypeCheck::Class {
            module: None,
            id: ACCESS_ID,
            name: "Access".into(),
        }) else {
            unreachable!()
        };
        let class = parent;
        let parent = self.heap.get_class(class).expect("Access class").prototype;
        let mut object = Object {
            parent: Some(parent),
            instance_class: Some(class),
            ..Object::default()
        };
        for (name, value) in [
            ("property", property.map_or(Value::Null, Value::string)),
            ("key", key.unwrap_or(Value::Null)),
        ] {
            let name = PklString::from(name);
            object.members.push(Member {
                flags: 0,
                entry: false,
                name: name.clone(),
                code: usize::MAX,
                local: false,
                method: false,
                ty: None,
                type_span: None,
                constant: false,
                fixed: false,
            });
            // VmObjectBuilder supplies constant declarations, not evaluated
            // member caches. Ordinary lookup publishes these values lazily;
            // the prototype's computed flags retain their real dependencies.
            object.member_values.insert(
                CacheKey {
                    entry: false,
                    owner: None,
                    name,
                    method: false,
                },
                value,
            );
        }
        Value::Object(self.heap.allocate(object))
    }

    pub(super) fn reference_access(
        &mut self,
        id: ObjectId,
        property: Option<&PklString>,
        key: Option<Value>,
    ) -> Result<Option<Value>, RuntimeError> {
        let mut reference = self
            .heap
            .get(id)?
            .reference()
            .cloned()
            .ok_or_else(|| invalid("missing reference payload"))?;
        let types = if let TypeCheck::Union { types, .. } = reference.referent.resolved() {
            types.clone()
        } else {
            vec![reference.referent.clone()]
        };
        let mut candidates = Vec::new();
        for ty in types {
            match self.reference_candidate(&ty, property, key.as_ref())? {
                Candidate::Type(candidate) => candidates.push(candidate),
                Candidate::Unavailable => {
                    return Err(self.reference_access_error(
                        id,
                        &reference,
                        &ty,
                        property,
                        key.as_ref(),
                        false,
                    )?);
                }
                Candidate::ExternalMember => {
                    return Err(self.reference_access_error(
                        id,
                        &reference,
                        &ty,
                        property,
                        key.as_ref(),
                        true,
                    )?);
                }
                Candidate::Pending => {
                    // The declaration continuation owns the pending resolution.
                    // Restored operands are roots below that continuation.
                    return Ok(None);
                }
            }
        }
        reference.referent = union(candidates, &self.program.module_name);
        reference.classes = self.collect_reference_classes(&reference.referent);
        reference.forced = false;
        reference
            .path
            .push(self.reference_access_value(property, key));
        Ok(Some(Value::Object(self.heap.allocate(Object {
            cold: Some(Box::new(crate::heap::ObjectCold {
                reference: Some(Box::new(reference)),
                ..crate::heap::ObjectCold::default()
            })),
            ..Object::default()
        }))))
    }

    fn reference_access_error(
        &self,
        id: ObjectId,
        reference: &Reference,
        failed: &TypeCheck,
        property: Option<&PklString>,
        key: Option<&Value>,
        external_member: bool,
    ) -> Result<RuntimeError, RuntimeError> {
        let failed = failed.resolved();
        let module = &self.program.module_name;
        let actual = export_type_name_value(reference, &self.heap, module)?;
        let referent = type_name_value(&reference.referent, module);
        let failed_type = type_name_value(failed, module);
        let union = !reference.referent.equivalent(failed);
        let mut error = if let Some(property) = property {
            let mut error = RuntimeError::new(
                ErrorKind::MissingMember,
                PklString::join(
                    &[
                        PklString::from("Cannot find property `")
                            .concat(property)
                            .concat(&"` in object of type `".into()),
                        actual.clone(),
                        "`.".into(),
                    ],
                    "",
                ),
            );
            error.hint = Some(if external_member {
                PklString::join(
                    &[
                        PklString::from("Cannot reference external property `")
                            .concat(property)
                            .concat(&"` in class `".into()),
                        failed_type,
                        "`.".into(),
                    ],
                    "",
                )
            } else if property == "output" && self.reference_module_class(failed) {
                "Cannot reference property `output` because it is defined inside external class `Module`.".into()
            } else if property == "default"
                && matches!(
                    failed,
                    TypeCheck::Collection(
                        CollectionKind::Dynamic | CollectionKind::Listing | CollectionKind::Mapping
                    ) | TypeCheck::ParameterizedCollection {
                        kind: CollectionKind::Listing | CollectionKind::Mapping,
                        ..
                    }
                )
            {
                let name = match failed {
                    TypeCheck::Collection(k)
                    | TypeCheck::ParameterizedCollection { kind: k, .. } => format!("{k:?}"),
                    _ => unreachable!(),
                };
                format!("Cannot reference property `default` in class `{name}`.").into()
            } else if union {
                PklString::join(
                    &[
                        PklString::from("Cannot find property `")
                            .concat(property)
                            .concat(&"` in type `".into()),
                        referent,
                        PklString::from("`.\n\t└─ Cannot find property `")
                            .concat(property)
                            .concat(&"` in type `".into()),
                        failed_type,
                        "`.".into(),
                    ],
                    "",
                )
            } else {
                PklString::join(
                    &[
                        PklString::from("Cannot find property `")
                            .concat(property)
                            .concat(&"` in type `".into()),
                        referent,
                        "`.".into(),
                    ],
                    "",
                )
            });
            error
        } else {
            let key = key.expect("subscript");
            let key_type = crate::diagnostic_values::type_name(key, &self.heap, module)?;
            let left =
                crate::diagnostic_values::render(&Value::Object(id), &self.heap, module, 80)?;
            let right = crate::diagnostic_values::render(key, &self.heap, module, 80)?;
            let headline = PklString::join(
                &[
                    "Operator `[]` is not defined for operand types `".into(),
                    actual,
                    PklString::from("` and `")
                        .concat(&key_type)
                        .concat(&"`.".into()),
                ],
                "",
            );
            let mut error = RuntimeError::with_program_values(
                ErrorKind::Type,
                headline,
                &[("Left operand", left), ("Right operand", right)],
            );
            error.hint = Some(if union {
                PklString::join(
                    &[
                        "Operator `[]` is not defined for operand types `".into(),
                        referent,
                        PklString::from("` and `").concat(&key_type).concat(
                            &"`.\n\t└─ Operator `[]` is not defined for operand types `".into(),
                        ),
                        failed_type,
                        PklString::from("` and `")
                            .concat(&key_type)
                            .concat(&"`.".into()),
                    ],
                    "",
                )
            } else {
                PklString::join(
                    &[
                        "Operator `[]` is not defined for operand types `".into(),
                        referent,
                        PklString::from("` and `")
                            .concat(&key_type)
                            .concat(&"`.".into()),
                    ],
                    "",
                )
            });
            error
        };
        error.span = None;
        Ok(error)
    }

    // VmReference checks the class relation to base.Module before looking at
    // a property declaration; an overriding annotation cannot remove the ban.
    fn reference_module_class(&self, ty: &TypeCheck) -> bool {
        let TypeCheck::Class { id, .. } = ty.resolved() else {
            return false;
        };
        if matches!(*id, MODULE_ID | output::MODULE) {
            return true;
        }
        self.heap
            .find_class(*id)
            .zip(self.heap.find_class(output::MODULE))
            .is_some_and(|(class, module)| self.heap.is_subclass(class, module))
    }

    fn reference_candidate(
        &mut self,
        ty: &TypeCheck,
        property: Option<&PklString>,
        key: Option<&Value>,
    ) -> Result<Candidate, RuntimeError> {
        let scalar_property = property.and_then(PklString::as_str);
        let ty = ty.resolved();
        let candidate = match ty {
            TypeCheck::Unknown => TypeCheck::Unknown,
            TypeCheck::Null => TypeCheck::Null,
            TypeCheck::Collection(CollectionKind::Dynamic) => {
                if scalar_property == Some("default") {
                    return Ok(Candidate::Unavailable);
                }
                TypeCheck::Unknown
            }
            TypeCheck::Class { .. }
                if scalar_property == Some("output") && self.reference_module_class(ty) =>
            {
                return Ok(Candidate::Unavailable);
            }
            TypeCheck::Class { id, .. } if property.is_some() => {
                let name = property.expect("property access");
                if *id == ACCESS_ID {
                    return Ok(match scalar_property {
                        Some("isProperty" | "isSubscript") => Candidate::Type(TypeCheck::Boolean),
                        Some("property") => Candidate::Type(normalize(
                            &TypeCheck::Nullable(Box::new(TypeCheck::String)),
                            &self.program.module_name,
                        )),
                        Some("key") => Candidate::Type(TypeCheck::Any),
                        _ => Candidate::Unavailable,
                    });
                }
                if let Some(TypeCheck::Class { id: ds_id, .. }) = classes::named_type("DataSize")
                    && *id == ds_id
                {
                    return Ok(match scalar_property {
                        Some(
                            "value" | "unit" | "isPositive" | "isBinaryUnit" | "isDecimalUnit",
                        ) => Candidate::ExternalMember,
                        _ => Candidate::Unavailable,
                    });
                }
                if *id == classes::REGEX {
                    return Ok(match scalar_property {
                        Some("pattern" | "groupCount") => Candidate::ExternalMember,
                        _ => Candidate::Unavailable,
                    });
                }
                if let Some(TypeCheck::Class { id: seq_id, .. }) = classes::named_type("IntSeq")
                    && *id == seq_id
                {
                    return Ok(match scalar_property {
                        Some("start" | "end" | "step") => Candidate::ExternalMember,
                        _ => Candidate::Unavailable,
                    });
                }
                if self.heap.find_class(*id).is_none() {
                    if builtins::name(*id).is_some() {
                        let _ = self.builtin_class(builtins::ty(*id));
                    } else if self.materialize_declared_class(*id)? {
                        return Ok(Candidate::Pending);
                    }
                }
                let receiver_proto = self
                    .heap
                    .find_class(*id)
                    .map(|class| self.heap.get_class(class).expect("live class").prototype);
                let mut current = receiver_proto;
                let mut found = false;
                let mut visited = BTreeSet::new();
                while let Some(owner) = current {
                    if !visited.insert(owner) {
                        return Err(RuntimeError::new(ErrorKind::Cycle, "cyclic parent chain"));
                    }
                    let object = self.heap.get(owner)?;
                    if let Some(member) = object
                        .members
                        .iter()
                        .find(|m| !m.local && !m.method && &m.name == name)
                    {
                        if member.external() {
                            return Ok(Candidate::ExternalMember);
                        }
                        found = true;
                        if let Some(ty) = &member.ty {
                            let ty = ty.clone();
                            // Class metadata carries a lexical declaration recipe,
                            // not a value check. Resolve it in the declaring
                            // prototype's environment while binding `this` to the
                            // referent's receiver class prototype.
                            let mut environment = object.environment.clone();
                            environment.this_value =
                                Some(Value::Object(receiver_proto.unwrap_or(owner)));
                            environment.scopes.insert(
                                0,
                                Scope {
                                    receiver: receiver_proto.unwrap_or(owner),
                                    owner,
                                },
                            );
                            let Some(resolved) = self.resolve_metadata_type(&ty, &environment)?
                            else {
                                return Ok(Candidate::Pending);
                            };
                            return Ok(Candidate::Type(normalize(
                                &resolved,
                                &self.program.module_name,
                            )));
                        }
                    }
                    current = object.parent;
                }
                if !found {
                    return Ok(Candidate::Unavailable);
                }
                TypeCheck::Unknown
            }
            TypeCheck::Collection(kind) if property.is_none() => {
                let key = key.expect("subscript key");
                match kind {
                    CollectionKind::List | CollectionKind::Listing
                        if matches!(key, Value::Int(_)) =>
                    {
                        TypeCheck::Unknown
                    }
                    CollectionKind::Mapping | CollectionKind::Map => TypeCheck::Unknown,
                    _ => return Ok(Candidate::Unavailable),
                }
            }
            TypeCheck::ParameterizedCollection { kind, arguments } if property.is_none() => {
                let key = key.expect("subscript key");
                match kind {
                    CollectionKind::List | CollectionKind::Listing
                        if matches!(key, Value::Int(_)) =>
                    {
                        // Apple Pkl 0.33.1 (#1993): unparameterized raw List/Listing resolves to unknown.
                        if let Some((elem, _)) = arguments.first() {
                            normalize(elem, &self.program.module_name)
                        } else {
                            TypeCheck::Unknown
                        }
                    }
                    CollectionKind::Mapping | CollectionKind::Map => {
                        // Apple Pkl 0.33.1 (#1993): unparameterized raw Map/Mapping accepts any key and resolves to unknown.
                        if arguments.is_empty() {
                            TypeCheck::Unknown
                        } else if arguments.len() >= 2
                            && reference_key_matches(
                                &arguments[0].0,
                                key,
                                &self.heap,
                                &self.program.module_name,
                            )
                        {
                            normalize(&arguments[1].0, &self.program.module_name)
                        } else {
                            return Ok(Candidate::Unavailable);
                        }
                    }
                    _ => return Ok(Candidate::Unavailable),
                }
            }
            // Pkl 0.33.0 VmReference checks `prop.isExternal()` directly on VmClass
            // (`VmReference.java:256`), rejecting external properties on builtin classes
            // with `EXTERNAL_MEMBER` while keeping non-external properties on abstract
            // base classes (`Collection`, `Number`) referenceable.
            TypeCheck::Collection(CollectionKind::List)
            | TypeCheck::ParameterizedCollection {
                kind: CollectionKind::List,
                ..
            } if property.is_some() => match scalar_property {
                Some(
                    "length" | "isEmpty" | "isNotEmpty" | "lastIndex" | "first" | "firstOrNull"
                    | "rest" | "restOrNull" | "last" | "lastOrNull" | "single" | "singleOrNull"
                    | "isDistinct" | "distinct" | "min" | "minOrNull" | "max" | "maxOrNull",
                ) => return Ok(Candidate::ExternalMember),
                _ => return Ok(Candidate::Unavailable),
            },
            TypeCheck::Collection(CollectionKind::Set)
            | TypeCheck::ParameterizedCollection {
                kind: CollectionKind::Set,
                ..
            } if property.is_some() => match scalar_property {
                Some(
                    "length" | "isEmpty" | "isNotEmpty" | "first" | "firstOrNull" | "rest"
                    | "restOrNull" | "last" | "lastOrNull" | "single" | "singleOrNull" | "min"
                    | "minOrNull" | "max" | "maxOrNull",
                ) => return Ok(Candidate::ExternalMember),
                _ => return Ok(Candidate::Unavailable),
            },
            TypeCheck::Collection(CollectionKind::Map)
            | TypeCheck::ParameterizedCollection {
                kind: CollectionKind::Map,
                ..
            } if property.is_some() => match scalar_property {
                Some("length" | "isEmpty" | "isNotEmpty" | "keys" | "values" | "entries") => {
                    return Ok(Candidate::ExternalMember);
                }
                _ => return Ok(Candidate::Unavailable),
            },
            TypeCheck::CollectionBase { .. } if property.is_some() => {
                let elem = builtin_type_param(usize::MAX - 500, "Element");
                let nullable = |inner: TypeCheck| {
                    normalize(
                        &TypeCheck::Nullable(Box::new(inner)),
                        &self.program.module_name,
                    )
                };
                let rest = || TypeCheck::CollectionBase {
                    arguments: vec![(elem.clone(), Span::new(0, 0))],
                };
                match scalar_property {
                    Some("length") => TypeCheck::Int,
                    Some("isEmpty" | "isNotEmpty") => TypeCheck::Boolean,
                    Some("first" | "last" | "single" | "min" | "max" | "maxOrNull") => elem,
                    Some("firstOrNull" | "lastOrNull" | "singleOrNull" | "minOrNull") => {
                        nullable(elem)
                    }
                    Some("rest") => rest(),
                    Some("restOrNull") => nullable(rest()),
                    _ => return Ok(Candidate::Unavailable),
                }
            }
            TypeCheck::Pair { .. } if property.is_some() => match scalar_property {
                Some("first" | "second" | "key" | "value") => {
                    return Ok(Candidate::ExternalMember);
                }
                _ => return Ok(Candidate::Unavailable),
            },
            TypeCheck::String if property.is_some() => match scalar_property {
                Some(
                    "length" | "lastIndex" | "isEmpty" | "isNotEmpty" | "isBlank" | "isNotBlank"
                    | "isRegex" | "isGlobPattern" | "isBase64" | "isValidUrl" | "md5" | "sha1"
                    | "sha256" | "sha256Int" | "base64" | "base64Decoded" | "base64DecodedBytes"
                    | "chars" | "codePoints",
                ) => return Ok(Candidate::ExternalMember),
                _ => return Ok(Candidate::Unavailable),
            },
            TypeCheck::Int if property.is_some() => match scalar_property {
                Some(
                    "ns" | "us" | "ms" | "s" | "min" | "h" | "d" | "b" | "kb" | "mb" | "gb" | "tb"
                    | "pb" | "kib" | "mib" | "gib" | "tib" | "pib" | "sign" | "abs" | "ceil"
                    | "floor" | "inv" | "isPositive" | "isFinite" | "isInfinite" | "isNaN"
                    | "isEven" | "isOdd" | "isNonZero",
                ) => return Ok(Candidate::ExternalMember),
                _ => return Ok(Candidate::Unavailable),
            },
            TypeCheck::Float if property.is_some() => match scalar_property {
                Some(
                    "ns" | "us" | "ms" | "s" | "min" | "h" | "d" | "b" | "kb" | "mb" | "gb" | "tb"
                    | "pb" | "kib" | "mib" | "gib" | "tib" | "pib" | "sign" | "abs" | "ceil"
                    | "floor" | "isPositive" | "isFinite" | "isInfinite" | "isNaN" | "isNonZero",
                ) => return Ok(Candidate::ExternalMember),
                _ => return Ok(Candidate::Unavailable),
            },
            TypeCheck::Number if property.is_some() => match scalar_property {
                Some("ns" | "us" | "ms" | "s" | "min" | "h" | "d") => TypeCheck::Duration,
                Some(
                    "b" | "kb" | "mb" | "gb" | "tb" | "pb" | "kib" | "mib" | "gib" | "tib" | "pib",
                ) => classes::named_type("DataSize").expect("DataSize class"),
                Some("sign" | "abs" | "ceil" | "floor") => TypeCheck::Number,
                Some("isPositive" | "isFinite" | "isInfinite" | "isNaN" | "isNonZero") => {
                    TypeCheck::Boolean
                }
                _ => return Ok(Candidate::Unavailable),
            },
            TypeCheck::Duration if property.is_some() => match scalar_property {
                Some("value" | "isoString" | "unit" | "isPositive") => {
                    return Ok(Candidate::ExternalMember);
                }
                _ => return Ok(Candidate::Unavailable),
            },
            TypeCheck::Bytes if property.is_some() => match scalar_property {
                Some(
                    "length" | "size" | "base64" | "hex" | "md5" | "sha1" | "sha256" | "sha256Int",
                ) => {
                    return Ok(Candidate::ExternalMember);
                }
                _ => return Ok(Candidate::Unavailable),
            },
            TypeCheck::MetaClass(name)
                if property.is_some()
                    && name == "Class"
                    && scalar_property == Some("simpleName") =>
            {
                return Ok(Candidate::ExternalMember);
            }
            TypeCheck::ClassType(_)
                if property.is_some() && scalar_property == Some("simpleName") =>
            {
                return Ok(Candidate::ExternalMember);
            }
            _ => return Ok(Candidate::Unavailable),
        };
        Ok(Candidate::Type(candidate))
    }
}
fn builtin_type_param(block: usize, name: &str) -> TypeCheck {
    TypeCheck::Parameter {
        block,
        name: name.into(),
    }
}
/// Pkl 0.33.0 (`VmReference.getCandidateSubscriptType`, #1933): checks whether
/// the normalized key type is `unknown`, a matching string literal, or a class
/// type that is a superclass of `key`'s runtime class.
fn reference_key_matches(ty: &TypeCheck, key: &Value, heap: &Heap, module: &PklString) -> bool {
    let normalized = normalize(ty, module);
    let Ok(actual) = classes::runtime_class(key, heap) else {
        return false;
    };
    let mut pending = vec![&normalized];
    while let Some(ty) = pending.pop() {
        let ty = ty.resolved();
        let matches = match ty {
            TypeCheck::Unknown => true,
            TypeCheck::Union { types, .. } => {
                pending.extend(types.iter().rev());
                false
            }
            TypeCheck::StringLiteral(literal) => {
                matches!(key, Value::String(value) if value == literal)
            }
            TypeCheck::IntegerAlias { .. }
            | TypeCheck::Nothing
            | TypeCheck::Parameter { .. }
            | TypeCheck::MethodParameter { .. }
            | TypeCheck::Function { syntax: true, .. } => false,
            _ => {
                if let Some(expected) = classes::BuiltinClass::from_type(ty) {
                    match actual {
                        classes::RuntimeClass::Builtin(actual_builtin) => {
                            expected.is_superclass_of(actual_builtin)
                        }
                        classes::RuntimeClass::Declared(actual_class) => {
                            classes::class_is_subclass_of(actual_class, expected.id(), heap)
                        }
                    }
                } else if let TypeCheck::Class { id, .. } = ty {
                    match actual {
                        classes::RuntimeClass::Declared(actual_class) => {
                            classes::class_is_subclass_of(actual_class, *id, heap)
                        }
                        classes::RuntimeClass::Builtin(_) => false,
                    }
                } else {
                    false
                }
            }
        };
        if matches {
            return true;
        }
    }
    false
}

pub(crate) fn export_type_name_value(
    reference: &Reference,
    heap: &Heap,
    module: &PklString,
) -> Result<PklString, RuntimeError> {
    let domain = crate::diagnostic_values::type_name(&reference.domain, heap, module)?;
    Ok(PklString::join(
        &[
            PklString::from("pkl.ref#Reference<")
                .concat(&domain)
                .concat(&", ".into()),
            type_name_value(&reference.referent, module),
            ">".into(),
        ],
        "",
    ))
}

/// Abstract builtin members on `pkl.ref#AbstractDomain` so concrete subclasses
/// omitting `renderReference(reference)` are rejected with Apple Pkl 0.33.0's diagnostic.
#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn builtin_members(
    blocks: &mut Vec<Vec<Instruction>>,
    metadata: &mut Vec<BlockMetadata>,
) -> BTreeMap<usize, Vec<Member>> {
    let source = crate::stdlib_sources::reference();
    let needle = "abstract function renderReference(reference: Reference<this, Any>): String";
    let start = source
        .text
        .find(needle)
        .expect("pinned AbstractDomain.renderReference");
    let decl_span = Span::new(start, start + needle.len());
    let body_block = blocks.len();
    blocks.push(vec![Instruction::Return]);
    metadata.push(BlockMetadata {
        source: Some(source.clone()),
        spans: vec![None],
        member: "#AbstractDomain.renderReference".into(),
        declaration: Some(decl_span),
        method_signature: Some(("renderReference(reference)".into(), 1)),
        type_parameter_count: 0,
        ..BlockMetadata::default()
    });
    let member_block = blocks.len();
    blocks.push(vec![
        Instruction::MakeFunction {
            block: body_block,
            arity: 1,
            method: true,
            capture_custom_this: false,
        },
        Instruction::Return,
    ]);
    metadata.push(BlockMetadata {
        source: Some(source),
        spans: vec![Some(decl_span), None],
        member: "#AbstractDomain.renderReference".into(),
        declaration: Some(decl_span),
        method_signature: Some(("renderReference(reference)".into(), 1)),
        type_parameter_count: 0,
        ..BlockMetadata::default()
    });
    let mut map = BTreeMap::new();
    map.insert(
        DOMAIN_ID,
        vec![Member {
            flags: crate::syntax::ModifierKind::Abstract.flag(),
            entry: false,
            name: "renderReference".into(),
            code: member_block,
            local: false,
            method: true,
            ty: None,
            type_span: None,
            constant: false,
            fixed: false,
        }],
    );
    map
}

/// Pkl 0.33.0 (`RefNodes.Reference`, #1849): compiled generic 2-argument
/// constructor `Reference<Domain, Type>(domain: Domain(this is AbstractDomain), data: Any)`.
#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn constructor_block(
    blocks: &mut Vec<Vec<Instruction>>,
    metadata: &mut Vec<BlockMetadata>,
) -> usize {
    let source = crate::stdlib_sources::reference();
    let decl_start = source
        .text
        .find("external const function Reference<Domain, Type>(")
        .expect("pinned Reference constructor");
    let find_after = |needle: &str| {
        let offset = source
            .text
            .entire()
            .range(decl_start..)
            .find(needle)
            .expect("pinned Reference fragment");
        Span::new(decl_start + offset, decl_start + offset + needle.len())
    };
    let domain_param_span = find_after("Domain(this is AbstractDomain)");
    let domain_type_span = Span::new(domain_param_span.start, domain_param_span.start + 6);
    let constraint_span = find_after("this is AbstractDomain");
    let any_span = find_after("Any");
    let decl_end = find_after("): Reference<Domain, Type>").end;
    let decl_span = Span::new(decl_start, decl_end);

    let constraint_block = blocks.len();
    blocks.push(vec![
        Instruction::LoadCustomThis,
        Instruction::TestType(Box::new(TypeCheck::RefDomain)),
        Instruction::Return,
    ]);
    metadata.push(BlockMetadata {
        source: Some(source.clone()),
        spans: vec![Some(constraint_span), Some(constraint_span), None],
        member: "#Reference".into(),
        ..BlockMetadata::default()
    });

    let block = blocks.len();
    let domain_ty = TypeCheck::Constrained {
        base: Box::new(TypeCheck::MethodParameter {
            block,
            index: 0,
            name: "Domain".into(),
            span: domain_type_span,
        }),
        base_span: domain_param_span,
        constraints: vec![ConstraintCode {
            section: None,
            block: constraint_block,
            arguments: BTreeMap::new(),
            argument_sources: BTreeMap::new(),
            span: constraint_span,
            module_environment: false,
            source: "this is AbstractDomain".into(),
        }],
    };

    blocks.push(vec![
        Instruction::LoadLocal(1),
        Instruction::CheckType(Box::new(domain_ty.clone())),
        Instruction::LoadLocal(0),
        Instruction::MakeReference,
        Instruction::Return,
    ]);
    metadata.push(BlockMetadata {
        source: Some(source),
        spans: vec![None, Some(domain_param_span), None, None, None],
        member: "#Reference".into(),
        declaration: Some(decl_span),
        type_parameter_count: 2,
        method_parameter_types: vec![domain_ty, TypeCheck::Any],
        method_parameter_sources: vec![
            Some(TypeArgumentSource {
                span: domain_param_span,
                text: "Domain(this is AbstractDomain)".into(),
            }),
            Some(TypeArgumentSource {
                span: any_span,
                text: "Any".into(),
            }),
        ],
        ..BlockMetadata::default()
    });
    block
}

/// Ordinary bytecode backs Access defaults, computed flags, and its property constraint.
#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn access_members(
    blocks: &mut Vec<Vec<Instruction>>,
    metadata: &mut Vec<BlockMetadata>,
) -> Vec<Member> {
    let source = crate::stdlib_sources::reference();
    let span = |fragment: &str| {
        let start = source.text.rfind(fragment).expect("pinned Access fragment");
        Span::new(start, start + fragment.len())
    };
    let constraint = blocks.len();
    blocks.push(vec![
        Instruction::GetProperty {
            name: "key".into(),
            owner_depth: 0,
            local: false,
        },
        Instruction::Constant(Value::Null),
        Instruction::Equal,
        Instruction::Return,
    ]);
    let predicate_span = span("key == null");
    metadata.push(BlockMetadata {
        source: Some(source.clone()),
        spans: vec![
            Some(Span::new(predicate_span.start, predicate_span.start + 3)),
            Some(predicate_span),
            Some(predicate_span),
            None,
        ],
        member: "#Access.property".into(),
        ..BlockMetadata::default()
    });
    let property_type = TypeCheck::Nullable(Box::new(TypeCheck::Constrained {
        base: Box::new(TypeCheck::String),
        base_span: span("String(key == null)?"),
        constraints: vec![ConstraintCode {
            section: None,
            block: constraint,
            arguments: BTreeMap::new(),
            argument_sources: BTreeMap::new(),
            span: predicate_span,
            module_environment: false,
            source: "key == null".into(),
        }],
    }));
    let mut members = Vec::new();
    for (name, ty, expression, code) in [
        (
            "isProperty",
            TypeCheck::Boolean,
            "property != null",
            vec![
                Instruction::LoadThis,
                Instruction::GetMember("property".into()),
                Instruction::Constant(Value::Null),
                Instruction::NotEqual,
                Instruction::Return,
            ],
        ),
        (
            "isSubscript",
            TypeCheck::Boolean,
            "property == null",
            vec![
                Instruction::LoadThis,
                Instruction::GetMember("property".into()),
                Instruction::Constant(Value::Null),
                Instruction::Equal,
                Instruction::Return,
            ],
        ),
        (
            "property",
            property_type,
            "String(key == null)?",
            vec![Instruction::Constant(Value::Null), Instruction::Return],
        ),
        (
            "key",
            TypeCheck::Any,
            "key: Any",
            vec![Instruction::Undefined("key".into()), Instruction::Return],
        ),
    ] {
        let index = blocks.len();
        let declaration = span(expression);
        let mut spans = vec![Some(declaration); code.len()];
        if matches!(name, "isProperty" | "isSubscript") {
            spans[1] = Some(Span::new(declaration.start, declaration.start + 8));
        }
        if name == "key" {
            spans[0] = Some(Span::new(declaration.start, declaration.start + 3));
        }
        metadata.push(BlockMetadata {
            source: Some(source.clone()),
            spans,
            member: format!("#Access.{name}").into(),
            declaration: Some(declaration),
            ..BlockMetadata::default()
        });
        blocks.push(code);
        members.push(Member {
            flags: 0,
            entry: false,
            name: name.into(),
            code: index,
            local: false,
            method: false,
            ty: Some(ty),
            type_span: Some(declaration),
            constant: false,
            fixed: matches!(name, "isProperty" | "isSubscript"),
        });
    }
    members
}

#[cfg(test)]
mod generic_metadata_tests {
    use super::*;

    #[test]
    fn reference_module_class_names_do_not_acquire_the_callers_module_prefix() {
        let mut vm = Vm::new(Arc::new(Program::new(vec![vec![Instruction::Return]])));
        let Value::Class(domain_class) = vm.builtin_class(TypeCheck::RefDomain) else {
            unreachable!()
        };
        let domain_parent = vm.heap.get_class(domain_class).unwrap().prototype;
        let domain = Value::Object(vm.heap.allocate(Object {
            parent: Some(domain_parent),
            instance_class: Some(domain_class),
            ..Default::default()
        }));
        for (is_module, name, module, expected) in [
            (true, "imported.module", None, "imported.module"),
            (
                false,
                "Child",
                Some("imported.module"),
                "imported.module#Child",
            ),
        ] {
            let ty = TypeCheck::Class {
                module: if is_module {
                    Some(name.into())
                } else {
                    module.map(PklString::from)
                },
                id: if is_module { 700 } else { 701 },
                name: if is_module {
                    "ModuleClass".into()
                } else {
                    name.into()
                },
            };
            let reference = Reference {
                domain: domain.clone(),
                data: Value::Null,
                path: Vec::new(),
                referent: normalize(&ty, &"caller".into()),
                classes: Vec::new(),
                forced: false,
            };
            assert_eq!(
                export_type_name_value(&reference, &vm.heap, &"caller".into()).unwrap(),
                PklString::from(format!(
                    "pkl.ref#Reference<pkl.ref#AbstractDomain, {expected}>"
                ))
            );
        }
        vm.close();
        assert_eq!(vm.heap_stats().slots, 0);
    }

    fn access_member(vm: &mut Vm, access: &Value, name: &str) -> Value {
        // Native constant declarations publish through the ordinary equality
        // continuation, which belongs to the caller's executing bytecode frame.
        let entry = Arc::make_mut(&mut vm.program)
            .alloc_block(
                vec![
                    Instruction::Input(0),
                    Instruction::GetMember(name.into()),
                    Instruction::Return,
                ],
                BlockMetadata {
                    spans: vec![None; 3],
                    ..Default::default()
                },
            )
            .unwrap();
        vm.start(entry, vec![access.clone()]).unwrap();
        for _ in 0..1_000 {
            vm.collect(std::slice::from_ref(access));
            match vm.poll(1) {
                VmPoll::Yielded => {}
                VmPoll::Ready(result) => return result.unwrap(),
                event => panic!("Access field requested unexpected work: {event:?}"),
            }
        }
        panic!("Access field did not settle")
    }

    #[test]
    fn reference_access_fields_stay_lazy_and_computed_flags_use_normal_caches() {
        let mut vm = Vm::new(Arc::new(Program::new(vec![vec![Instruction::Return]])));
        let access = vm.reference_access_value(Some(&"name".into()), None);
        let id = access.as_object().unwrap();
        assert!(vm.heap.get(id).unwrap().cache_is_empty());
        assert_eq!(
            access_member(&mut vm, &access, "isProperty"),
            Value::Bool(true)
        );
        let cached: Vec<_> = vm
            .heap
            .get(id)
            .unwrap()
            .cache_slots
            .iter()
            .map(|slot| slot.key.name.clone())
            .collect();
        assert_eq!(cached, ["property", "isProperty"]);
        assert_eq!(
            access_member(&mut vm, &access, "property"),
            Value::string("name")
        );
        assert_eq!(
            access_member(&mut vm, &access, "isSubscript"),
            Value::Bool(false)
        );
        assert_eq!(access_member(&mut vm, &access, "key"), Value::Null);
        vm.close();
        assert_eq!(vm.heap_stats().slots, 0);
    }

    #[test]
    fn diagnostics_render_unforced_reference_path_constants_after_gc() {
        let mut vm = Vm::new(Arc::new(Program::new(vec![vec![Instruction::Return]])));
        let property = vm.reference_access_value(Some(&"name".into()), None);
        let key = vm.heap.allocate(Object::default());
        let subscript = vm.reference_access_value(None, Some(Value::Object(key)));
        let reference = Value::Object(vm.heap.allocate(Object {
            cold: Some(Box::new(crate::heap::ObjectCold {
                reference: Some(Box::new(Reference {
                    domain: Value::Null,
                    data: Value::Null,
                    path: vec![property.clone(), subscript.clone()],
                    referent: TypeCheck::Int,
                    classes: vec![],
                    forced: false,
                })),
                ..crate::heap::ObjectCold::default()
            })),
            ..Object::default()
        }));
        vm.collect(std::slice::from_ref(&reference));
        assert!(vm.heap.get(key).is_ok(), "unforced path key remains traced");
        let render =
            |vm: &Vm| crate::diagnostic_values::render(&reference, &vm.heap, "test", 1000).unwrap();
        assert_eq!(
            render(&vm),
            "Reference(null, Int, null).name[new Dynamic {}]"
        );
        for access in [&property, &subscript] {
            assert!(
                vm.heap
                    .get(access.as_object().unwrap())
                    .unwrap()
                    .cache_is_empty()
            );
        }
        // Completed caches retain the same rendering behavior. Ordinary forcing
        // and its cache publication are covered by the adjacent Access tests.
        for access in [&property, &subscript] {
            let object = vm.heap.get_mut(access.as_object().unwrap()).unwrap();
            for (key, value) in object.member_values.clone() {
                object.complete_cache(key, value);
            }
        }
        vm.collect(std::slice::from_ref(&reference));
        assert_eq!(
            render(&vm),
            "Reference(null, Int, null).name[new Dynamic {}]"
        );
        vm.close();
        assert_eq!(vm.heap_stats().slots, 0);
    }

    #[test]
    fn lazy_reference_access_payload_survives_gc_and_amendment_uses_its_own_cache() {
        let mut vm = Vm::new(Arc::new(Program::new(vec![vec![Instruction::Return]])));
        let key = vm.heap.allocate(Object::default());
        let parent = vm.reference_access_value(None, Some(Value::Object(key)));
        let parent_id = parent.as_object().unwrap();
        let instance_class = vm.heap.get(parent_id).unwrap().instance_class;
        let access = Value::Object(vm.heap.allocate(Object {
            parent: Some(parent_id),
            instance_class,
            ..Object::default()
        }));
        vm.collect(std::slice::from_ref(&access));
        assert!(
            vm.heap.get(key).is_ok(),
            "unforced native key must remain traced"
        );
        assert_eq!(
            access_member(&mut vm, &access, "isSubscript"),
            Value::Bool(true)
        );
        assert!(vm.heap.get(parent_id).unwrap().cache_is_empty());
        assert_eq!(access_member(&mut vm, &access, "key"), Value::Object(key));
        vm.collect(std::slice::from_ref(&access));
        assert!(vm.heap.get(key).is_ok());
        vm.close();
        assert_eq!(vm.heap_stats().slots, 0);
    }

    fn collection(kind: CollectionKind, arguments: Vec<TypeCheck>) -> TypeCheck {
        TypeCheck::ParameterizedCollection {
            kind,
            arguments: arguments
                .into_iter()
                .map(|ty| (ty, Span::new(0, 0)))
                .collect(),
        }
        .shared()
    }

    fn nested_list(mut ty: TypeCheck, depth: usize) -> TypeCheck {
        for _ in 0..depth {
            ty = collection(CollectionKind::List, vec![ty]);
        }
        ty
    }

    #[test]
    fn exported_metadata_handles_deep_arguments_on_small_stack() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let depth = 2048;
                let integer = nested_list(TypeCheck::Int, depth);
                let same = nested_list(TypeCheck::Int, depth);
                let number = nested_list(TypeCheck::Number, depth);
                let normalized = normalize(&integer, &"test".into());
                assert_eq!(metadata_key(&integer), metadata_key(&normalized));
                assert_eq!(metadata_key(&integer), metadata_key(&same));
                assert_ne!(metadata_key(&integer), metadata_key(&number));
                assert_eq!(
                    type_name(&normalized, &"test".into()),
                    format!("{}Int{}", "List<".repeat(depth), ">".repeat(depth))
                );
                let heap = Heap::default();
                assert!(is_subtype(&integer, &number, &heap));
                assert!(!is_subtype(&number, &integer, &heap));
            })
            .expect("small-stack thread")
            .join()
            .expect("deep metadata remains stack safe");
    }

    #[test]
    fn exported_metadata_preserves_sharing_without_changing_identity() {
        let mut branching = TypeCheck::Int.shared();
        for _ in 0..256 {
            branching = collection(CollectionKind::Mapping, vec![branching.clone(), branching]);
        }
        let key = metadata_key(&branching);
        assert!(
            key.len() < 32 * 1024,
            "metadata encoding must not expand the shared tree"
        );
        assert_eq!(key, metadata_key(&normalize(&branching, &"test".into())));
        let shared = collection(CollectionKind::List, vec![TypeCheck::Int]);
        let shared_twice = collection(CollectionKind::Mapping, vec![shared.clone(), shared]);
        let independent = collection(
            CollectionKind::Mapping,
            vec![
                collection(CollectionKind::List, vec![TypeCheck::Int]),
                collection(CollectionKind::List, vec![TypeCheck::Int]),
            ],
        );
        assert_eq!(metadata_key(&shared_twice), metadata_key(&independent));
        let changed = collection(
            CollectionKind::Mapping,
            vec![
                collection(CollectionKind::List, vec![TypeCheck::Int]),
                collection(CollectionKind::List, vec![TypeCheck::Float]),
            ],
        );
        assert_ne!(metadata_key(&shared_twice), metadata_key(&changed));
    }

    #[test]
    fn shared_exported_metadata_keeps_arrow_alias_and_constraint_identity() {
        assert!(is_subtype(
            &TypeCheck::Class {
                module: None,
                id: DOMAIN_ID,
                name: "Domain".into()
            }
            .shared(),
            &TypeCheck::RefDomain,
            &Heap::default(),
        ));
        let alias = |declaration| {
            TypeCheck::NamedAlias {
                declaration,
                default_origin: None,
                name: "Alias".into(),
                arguments: vec![TypeCheck::String],
                expanded: Box::new(TypeCheck::Int),
            }
            .shared()
        };
        let arrow = |ty| {
            TypeCheck::Function {
                parameters: Some(vec![ty]),
                result: Box::new(TypeCheck::Boolean),
                syntax: true,
                parameterized: true,
            }
            .shared()
        };
        let a = arrow(alias(1));
        let b = arrow(alias(2));
        // Un-normalized metadata preserves distinct alias declarations;
        // Pkl 0.33.0 VmType normalization expands aliases inside arrow functions.
        assert_ne!(metadata_key(&a), metadata_key(&b));
        assert_eq!(
            metadata_key(&normalize(&a, &"test".into())),
            metadata_key(&normalize(&b, &"test".into()))
        );
        assert_eq!(
            type_name(&a, &"test".into()),
            "(test#Alias<String>) -> Boolean"
        );
        assert!(is_subtype(&a, &a, &Heap::default()));
        let constrained = |source: &str| {
            TypeCheck::Constrained {
                base: Box::new(TypeCheck::Int),
                base_span: Span::new(0, 0),
                constraints: vec![ConstraintCode {
                    section: None,
                    block: 0,
                    arguments: BTreeMap::new(),
                    argument_sources: BTreeMap::new(),
                    source: source.into(),
                    span: Span::new(0, 0),
                    module_environment: false,
                }],
            }
            .shared()
        };
        let a = arrow(constrained("this > 0"));
        let b = arrow(constrained("this>0"));
        assert_ne!(metadata_key(&a), metadata_key(&b));
        assert_eq!(
            metadata_key(&normalize(&constrained("this > 0"), &"test".into())),
            metadata_key(&TypeCheck::Int)
        );
    }
}
