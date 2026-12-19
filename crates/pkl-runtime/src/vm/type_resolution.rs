//! Declaration lookup is evaluator work. Recipes contain code identities, never heap handles.
use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum TypeRecipeKind {
    #[default]
    Named,
    Module,
    This {
        custom_this: bool,
        enclosing_class: Option<(PklString, bool)>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct TypeRecipe {
    pub unit: crate::modules::UnitId,
    pub kind: TypeRecipeKind,
    pub path: Vec<PklString>,
    pub names: Vec<Span>,
    pub span: Span,
    pub argument_spans: Vec<Span>,
    pub builtin: Option<Result<TypeCheck, RuntimeError>>,
    /// Selected only after forcing the actual canonical ref-module receiver.
    pub reference: Option<Result<TypeCheck, RuntimeError>>,
    /// A compiled argument error is evaluated only after its actual base class
    /// admits that argument.
    pub failure: Option<RuntimeError>,
}

#[derive(Clone, Debug)]
pub(super) struct AliasDefinition {
    pub parameters: Vec<PklString>,
    pub body: TypeCheck,
    pub origin: RuntimeFrame,
}

#[derive(Clone)]
pub(super) enum DeclarationValue {
    Value(Value),
    Builtin(TypeCheck),
    /// A module type first resolved in an open/abstract module remains a
    /// receiver-dependent self type. A closed first receiver is cached as Class.
    ModuleSelf(ObjectId),
    /// A `this` type first resolved in an open/abstract class/module remains a
    /// receiver-dependent self type; `declared_class` backs `getVmClass()` (e.g. `@this`).
    ThisSelf {
        declared_class: ObjectId,
        custom_this: bool,
    },
}

pub(super) type CustomThisSite = (usize, usize);

#[derive(Clone)]
pub(super) struct Need {
    recipe: usize,
    owner: ObjectId,
    module_receiver: Option<ObjectId>,
    this_receiver: Option<Value>,
    custom_this_site: Option<CustomThisSite>,
}

enum ResolutionFailure {
    Need(Box<Need>),
    Error(RuntimeError),
}
impl From<RuntimeError> for ResolutionFailure {
    fn from(error: RuntimeError) -> Self {
        Self::Error(error)
    }
}

enum Phase {
    Import,
    Type,
    ClassMaterialize,
}
pub(super) struct DeclaredRun {
    need: Need,
    phase: Phase,
    retry_instruction: bool,
    imported: Option<ObjectId>,
}
impl DeclaredRun {
    pub(super) fn span(&self, program: &Program) -> Span {
        program.type_recipes[self.need.recipe].span
    }
    pub(super) fn roots(&self, roots: &mut Vec<Value>) {
        roots.push(Value::Object(self.need.owner));
        roots.extend(self.need.module_receiver.map(Value::Object));
        roots.extend(self.need.this_receiver.iter().cloned());
        roots.extend(self.imported.map(Value::Object));
    }
}

impl TypeCheck {
    #[inline]
    pub(super) fn has_declared(&self) -> bool {
        self.has_declared_depth(0)
    }

    fn has_declared_depth(&self, depth: u8) -> bool {
        match self {
            Self::Any
            | Self::Unknown
            | Self::Nothing
            | Self::NonNull
            | Self::Null
            | Self::Boolean
            | Self::Int
            | Self::Float
            | Self::Number
            | Self::String
            | Self::Duration
            | Self::Bytes
            | Self::RefDomain
            | Self::StringLiteral(_)
            | Self::IntegerAlias { .. }
            | Self::MetaClass(_)
            | Self::Collection(_)
            | Self::Class { .. }
            | Self::Parameter { .. }
            | Self::MethodParameter { .. } => return false,
            Self::Declared { .. } => return true,
            Self::Shared(node) => return node.has_declared(),
            _ if depth < 8 => {
                let next = depth + 1;
                return match self {
                    Self::Nullable(inner)
                    | Self::Alias(inner)
                    | Self::GenericAlias(inner)
                    | Self::ClassType(inner)
                    | Self::VarArgs { element: inner, .. } => inner.has_declared_depth(next),
                    Self::NamedAlias {
                        arguments,
                        expanded,
                        ..
                    } => {
                        expanded.has_declared_depth(next)
                            || arguments.iter().any(|t| t.has_declared_depth(next))
                    }
                    Self::Reference { domain, referent } => {
                        domain.has_declared_depth(next) || referent.has_declared_depth(next)
                    }
                    Self::Function {
                        parameters, result, ..
                    } => {
                        result.has_declared_depth(next)
                            || parameters
                                .as_ref()
                                .is_some_and(|ps| ps.iter().any(|t| t.has_declared_depth(next)))
                    }
                    Self::CollectionBase { arguments }
                    | Self::Pair { arguments }
                    | Self::ParameterizedCollection { arguments, .. } => {
                        arguments.iter().any(|(t, _)| t.has_declared_depth(next))
                    }
                    Self::Union { types, .. } => types.iter().any(|t| t.has_declared_depth(next)),
                    Self::Constrained {
                        base, constraints, ..
                    } => {
                        base.has_declared_depth(next)
                            || constraints
                                .iter()
                                .any(|c| c.arguments.values().any(|t| t.has_declared_depth(next)))
                    }
                    _ => unreachable!(),
                };
            }
            _ => {}
        }
        let mut pending = vec![self];
        let mut visited = BTreeSet::new();
        while let Some(ty) = pending.pop() {
            if let Self::Shared(node) = ty {
                if node.has_declared() {
                    return true;
                }
                continue;
            }
            if !visited.insert(ty as *const Self) {
                continue;
            }
            if matches!(ty, Self::Declared { .. }) {
                return true;
            }
            pending.extend(ty.type_children());
            if let Self::Constrained { constraints, .. } = ty {
                pending.extend(
                    constraints
                        .iter()
                        .flat_map(|constraint| constraint.arguments.values()),
                );
            }
        }
        false
    }

    /// Rebuild a type graph while preserving declaration and source metadata.
    fn map_children<E>(
        &self,
        mut map: impl FnMut(&TypeCheck) -> Result<TypeCheck, E>,
    ) -> Result<Self, E> {
        use TypeCheck::*;
        Ok(match self.resolved() {
            VarArgs { element, span } => VarArgs {
                element: Box::new(map(element)?),
                span: *span,
            },
            Nullable(inner) => Nullable(Box::new(map(inner)?)),
            Alias(inner) => Alias(Box::new(map(inner)?)),
            GenericAlias(inner) => GenericAlias(Box::new(map(inner)?)),
            ClassType(inner) => ClassType(Box::new(map(inner)?)),
            NamedAlias {
                declaration,
                name,
                arguments,
                expanded,
                default_origin,
            } => NamedAlias {
                declaration: *declaration,
                name: name.clone(),
                arguments: arguments.iter().map(&mut map).collect::<Result<_, _>>()?,
                expanded: Box::new(map(expanded)?),
                default_origin: default_origin.clone(),
            },
            Constrained {
                base,
                base_span,
                constraints,
            } => Constrained {
                base: Box::new(map(base)?),
                base_span: *base_span,
                constraints: constraints
                    .iter()
                    .map(|constraint| {
                        let mut result = constraint.clone();
                        result.arguments = constraint
                            .arguments
                            .iter()
                            .map(|(name, ty)| Ok((name.clone(), map(ty)?)))
                            .collect::<Result<_, E>>()?;
                        Ok(result)
                    })
                    .collect::<Result<_, E>>()?,
            },
            Function {
                parameters,
                result,
                syntax,
                parameterized,
            } => Function {
                parameters: parameters
                    .as_ref()
                    .map(|values| values.iter().map(&mut map).collect::<Result<_, _>>())
                    .transpose()?,
                result: Box::new(map(result)?),
                syntax: *syntax,
                parameterized: *parameterized,
            },
            Union {
                string_literals,
                types,
                spans,
                labels,
                default,
            } => Union {
                string_literals: *string_literals,
                types: types.iter().map(&mut map).collect::<Result<_, _>>()?,
                spans: spans.clone(),
                labels: labels.clone(),
                default: *default,
            },
            Reference { domain, referent } => Reference {
                domain: Box::new(map(domain)?),
                referent: Box::new(map(referent)?),
            },
            ParameterizedCollection { kind, arguments } => ParameterizedCollection {
                kind: *kind,
                arguments: arguments
                    .iter()
                    .map(|(ty, span)| Ok((map(ty)?, *span)))
                    .collect::<Result<_, E>>()?,
            },
            Pair { arguments } => Pair {
                arguments: arguments
                    .iter()
                    .map(|(ty, span)| Ok((map(ty)?, *span)))
                    .collect::<Result<_, E>>()?,
            },
            CollectionBase { arguments } => CollectionBase {
                arguments: arguments
                    .iter()
                    .map(|(ty, span)| Ok((map(ty)?, *span)))
                    .collect::<Result<_, E>>()?,
            },
            other => other.clone(),
        })
    }
}

impl Vm {
    fn custom_this_site(&self) -> Option<CustomThisSite> {
        self.frames
            .iter()
            .rev()
            .find(|frame| frame.type_run.is_some())
            .map(|frame| (frame.block, frame.pc.saturating_sub(1)))
    }

    pub(super) fn declaring_module(
        &self,
        environment: &Environment,
        self_type: bool,
    ) -> Result<ObjectId, RuntimeError> {
        let mut scope = environment
            .scopes
            .last()
            .cloned()
            .ok_or_else(|| invalid("type resolution has no lexical module"))?;
        let mut seen = SmallObjectIdSet::new();
        while seen.insert(scope.owner) {
            let object = self.heap.get(scope.owner)?;
            if object.is_module {
                // `module` is a receiver-dependent self type. Ordinary named
                // declarations retain the lexical owner's lookup/cache key.
                return Ok(if self_type {
                    scope.receiver
                } else {
                    scope.owner
                });
            }
            scope = object
                .environment
                .scopes
                .last()
                .cloned()
                .ok_or_else(|| invalid("type owner has no enclosing module"))?;
        }
        Err(invalid("cyclic lexical type owner"))
    }

    pub(super) fn alias_check_environment(
        &self,
        declaration: usize,
        environment: &Environment,
    ) -> Result<Option<Environment>, RuntimeError> {
        if let Some(alias) = self.alias_singletons.get(&declaration) {
            return Ok(Some(self.heap.get(*alias)?.environment.clone()));
        }
        // Inlined aliases need not have had their value forced. Locate the
        // published declaration owner without evaluating the alias or its body.
        let mut pending: Vec<_> = environment
            .scopes
            .iter()
            .rev()
            .map(|scope| scope.owner)
            .collect();
        let mut visited = SmallObjectIdSet::new();
        while let Some(owner) = pending.pop() {
            if !visited.insert(owner) {
                continue;
            }
            let object = self.heap.get(owner)?;
            if object.members.iter().any(|member| matches!(
                self.program.blocks.get(member.code).and_then(|block| block.first()),
                Some(Instruction::BeginTypeAlias { declaration: found, .. }) if *found == declaration
            )) {
                let mut lexical = object.environment.clone();
                lexical.scopes.insert(0, Scope { receiver: owner, owner });
                return Ok(Some(lexical));
            }
            pending.extend(
                object
                    .environment
                    .scopes
                    .iter()
                    .rev()
                    .map(|scope| scope.owner),
            );
            pending.extend(object.parent);
        }
        Ok(None)
    }

    fn materialize_type(
        &self,
        ty: &TypeCheck,
        environment: &Environment,
        for_default: bool,
        for_static_class: bool,
        final_type: &mut bool,
    ) -> Result<TypeCheck, ResolutionFailure> {
        // Postorder work avoids Rust recursion even when a deep shared generic
        // graph acquires a declaration leaf. Context ids distinguish alias
        // instantiations whose formal arguments differ.
        type Context = (usize, Arc<Environment>);
        enum Work {
            Visit(TypeCheck, Context),
            Rebuild(TypeCheck, usize),
            Changed,
            Shared(TypeCheck, (usize, *const TypeCheck)),
            Alias(ObjectId, usize, Context, Span, Option<RuntimeFrame>),
            Parameterized(classes::BuiltinClass, Vec<Span>, Span),
            ExpandedAlias {
                declaration: usize,
                name: PklString,
                arguments: Vec<TypeCheck>,
                origin: RuntimeFrame,
                use_origin: Option<RuntimeFrame>,
            },
        }
        let mut work = vec![Work::Visit(ty.clone(), (0, Arc::new(environment.clone())))];
        let mut values: Vec<(TypeCheck, bool)> = Vec::new();
        // Retaining the original node makes pointer keys stable for this run.
        let mut memo: BTreeMap<(usize, *const TypeCheck), (TypeCheck, TypeCheck, bool)> =
            BTreeMap::new();
        let mut next_context = 1;
        let mut visited_nodes: usize = 0;
        let mut alias_depth: usize = 0;
        while let Some(task) = work.pop() {
            match task {
                Work::Visit(ty, context) => {
                    visited_nodes += 1;
                    if visited_nodes > MAX_TYPE_COMPILE_NODES || work.len() > MAX_TYPE_COMPILE_NODES
                    {
                        return Err(RuntimeError::new(
                            ErrorKind::Type,
                            "Type expression exceeds maximum expansion complexity.",
                        )
                        .into());
                    }
                    if let TypeCheck::Shared(node) = &ty {
                        if !node.has_declared() {
                            values.push((ty, false));
                            continue;
                        }
                        let key = (context.0, ty.resolved() as *const TypeCheck);
                        if let Some((_, value, changed)) = memo.get(&key) {
                            values.push((value.clone(), *changed));
                        } else {
                            let inner = ty.resolved().clone();
                            work.push(Work::Shared(ty, key));
                            work.push(Work::Visit(inner, context));
                        }
                        continue;
                    }
                    if let TypeCheck::Declared { recipe, arguments } = ty {
                        let definition = &self.program.type_recipes[recipe];
                        let owner = self.declaring_module(&context.1, false)?;
                        let module_receiver = matches!(definition.kind, TypeRecipeKind::Module)
                            .then(|| self.declaring_module(&context.1, true))
                            .transpose()?;
                        let this_receiver = match &definition.kind {
                            TypeRecipeKind::This {
                                custom_this,
                                enclosing_class: None,
                            } => {
                                let env = environment;
                                if *custom_this {
                                    env.custom_this
                                        .and_then(|slot| self.heap.custom_this(slot).ok().flatten())
                                        .or_else(|| env.this_value.clone())
                                        .or_else(|| {
                                            env.scopes.first().map(|s| Value::Object(s.receiver))
                                        })
                                } else {
                                    env.this_value.clone().or_else(|| {
                                        env.scopes.first().map(|s| Value::Object(s.receiver))
                                    })
                                }
                            }
                            _ => None,
                        };
                        let is_site_scoped_custom_this = matches!(
                            definition.kind,
                            TypeRecipeKind::This {
                                custom_this: true,
                                enclosing_class: None,
                            }
                        );
                        let custom_this_site = if is_site_scoped_custom_this {
                            *final_type = false;
                            self.custom_this_site()
                        } else {
                            None
                        };
                        let cached_decl = if is_site_scoped_custom_this {
                            self.custom_this_declarations
                                .get(&(recipe, owner, custom_this_site))
                        } else {
                            self.resolved_declarations.get(&(recipe, owner))
                        };
                        let value = cached_decl.ok_or_else(|| {
                            ResolutionFailure::Need(Box::new(Need {
                                recipe,
                                owner,
                                module_receiver,
                                this_receiver,
                                custom_this_site,
                            }))
                        })?;
                        match value {
                            DeclarationValue::ModuleSelf(declared_class) => {
                                *final_type = false;
                                let class_id = if for_static_class {
                                    *declared_class
                                } else {
                                    // The declaration established a non-final module
                                    // type; defaults/checks now use the invocation's
                                    // module even when an alias supplies lexical names.
                                    // Alias checking swaps in its declaration frame;
                                    // createDefaultValue deliberately keeps the caller.
                                    let receiver = self.declaring_module(
                                        if for_default { environment } else { &context.1 },
                                        true,
                                    )?;
                                    self.heap
                                        .object_class(receiver)?
                                        .ok_or_else(|| invalid("module self type has no class"))?
                                };
                                let proto =
                                    self.heap.get(self.heap.get_class(class_id)?.prototype)?;
                                let class = self.heap.class_definition(class_id)?;
                                values.push((
                                    TypeCheck::Class {
                                        module: if proto.is_module {
                                            Some(class.name.clone())
                                        } else {
                                            class.module.clone()
                                        },
                                        id: class.id,
                                        name: if proto.is_module {
                                            "ModuleClass".into()
                                        } else {
                                            class.name.clone()
                                        },
                                    },
                                    true,
                                ));
                            }
                            DeclarationValue::ThisSelf {
                                declared_class,
                                custom_this,
                            } => {
                                *final_type = false;
                                if for_static_class {
                                    let class = self.heap.class_definition(*declared_class)?;
                                    values.push((
                                        classes::specialized_type(
                                            class.module.as_ref(),
                                            &class.name,
                                        )
                                        .unwrap_or_else(
                                            || TypeCheck::Class {
                                                module: class.module.clone(),
                                                id: class.id,
                                                name: class.name.clone(),
                                            },
                                        ),
                                        true,
                                    ));
                                } else {
                                    let receiver = if *custom_this {
                                        environment
                                            .custom_this
                                            .and_then(|slot| {
                                                self.heap.custom_this(slot).ok().flatten()
                                            })
                                            .or_else(|| environment.this_value.clone())
                                            .or_else(|| {
                                                environment
                                                    .scopes
                                                    .first()
                                                    .map(|s| Value::Object(s.receiver))
                                            })
                                    } else {
                                        environment.this_value.clone().or_else(|| {
                                            environment
                                                .scopes
                                                .first()
                                                .map(|s| Value::Object(s.receiver))
                                        })
                                    }
                                    .ok_or_else(|| invalid("this self type has no receiver"))?;
                                    let resolved = self.self_type_for_value(&receiver)?;
                                    values.push((resolved, true));
                                }
                            }
                            DeclarationValue::Builtin(ty) => {
                                work.push(Work::Changed);
                                work.push(Work::Visit(ty.substituted(&context.1)?, context));
                            }
                            DeclarationValue::Value(Value::Class(id)) => {
                                if !arguments.is_empty() {
                                    let builtin = self.check_class_type_arity(
                                        *id,
                                        arguments.len(),
                                        definition.span,
                                    )?;
                                    let builtin = builtin.ok_or_else(|| {
                                        invalid("non-generic class passed nonempty arity")
                                    })?;
                                    work.push(Work::Parameterized(
                                        builtin,
                                        definition.argument_spans.clone(),
                                        definition.span,
                                    ));
                                    for argument in arguments.into_iter().rev() {
                                        work.push(Work::Visit(argument, context.clone()));
                                    }
                                    continue;
                                }
                                let proto = self.heap.get(self.heap.get_class(*id)?.prototype)?;
                                let class = proto
                                    .class_definition
                                    .as_ref()
                                    .ok_or_else(|| invalid("resolved class metadata missing"))?;
                                values.push((
                                    classes::specialized_type(class.module.as_ref(), &class.name)
                                        .unwrap_or_else(|| TypeCheck::Class {
                                            module: if proto.is_module {
                                                Some(class.name.clone())
                                            } else {
                                                class.module.clone()
                                            },
                                            id: class.id,
                                            name: if proto.is_module {
                                                "ModuleClass".into()
                                            } else {
                                                class.name.clone()
                                            },
                                        }),
                                    true,
                                ));
                            }
                            DeclarationValue::Value(Value::Object(id)) => {
                                let class = collections::typed_class(&self.heap, *id)?
                                    .ok_or_else(|| invalid("module type has no class"))?;
                                if !arguments.is_empty() {
                                    return Err(RuntimeError::new(
                                        ErrorKind::Type,
                                        PklString::from("Class `")
                                            .concat(&class.name)
                                            .concat(&"` does not have type parameters.".into()),
                                    )
                                    .at(definition.argument_spans[0])
                                    .into());
                                }
                                self.declared_module_class(*id, definition.span)?;
                                let is_module = self.heap.get(*id)?.is_module;
                                values.push((
                                    TypeCheck::Class {
                                        module: if is_module {
                                            Some(class.name.clone())
                                        } else {
                                            class.module.clone()
                                        },
                                        id: class.id,
                                        name: if is_module {
                                            "ModuleClass".into()
                                        } else {
                                            class.name.clone()
                                        },
                                    },
                                    true,
                                ));
                            }
                            DeclarationValue::Value(Value::TypeAlias(id)) => {
                                let use_origin =
                                    definition.argument_spans.first().and_then(|span| {
                                        self.program
                                            .units
                                            .get(definition.unit.0 as usize)
                                            .and_then(|unit| unit.source.clone())
                                            .map(|source| RuntimeFrame {
                                                anonymous: false,
                                                source: Some(source),
                                                span: *span,
                                                member: PklString::default(),
                                            })
                                    });
                                work.push(Work::Alias(
                                    *id,
                                    arguments.len(),
                                    context.clone(),
                                    definition.span,
                                    use_origin,
                                ));
                                for argument in arguments.into_iter().rev() {
                                    work.push(Work::Visit(argument, context.clone()));
                                }
                            }
                            _ => {
                                return Err(invalid(
                                    "resolved declaration is not a class or alias",
                                )
                                .into());
                            }
                        }
                        continue;
                    }
                    let mut children: Vec<_> = ty.type_children().cloned().collect();
                    if let TypeCheck::Constrained { constraints, .. } = &ty {
                        children.extend(
                            constraints
                                .iter()
                                .flat_map(|constraint| constraint.arguments.values().cloned()),
                        );
                    }
                    if children.is_empty() {
                        values.push((ty, false));
                        continue;
                    }
                    // Locally compiled aliases already carry their expanded
                    // body rather than a Declared lookup. Preserve the same
                    // lexical receiver swap as the runtime alias path above.
                    let alias_context = if !for_default
                        && let TypeCheck::NamedAlias { declaration, .. } = &ty
                        && let Some(lexical) =
                            self.alias_check_environment(*declaration, &context.1)?
                    {
                        let id = next_context;
                        next_context += 1;
                        Some((id, Arc::new(lexical)))
                    } else {
                        None
                    };
                    let expanded_index = children.len() - 1;
                    work.push(Work::Rebuild(ty, children.len()));
                    for (index, child) in children.into_iter().enumerate().rev() {
                        let child_context = if index == expanded_index {
                            alias_context.as_ref().unwrap_or(&context)
                        } else {
                            &context
                        };
                        work.push(Work::Visit(child, child_context.clone()));
                    }
                }
                Work::Changed => values.last_mut().expect("builtin type result").1 = true,
                Work::Parameterized(builtin, spans, span) => {
                    let count = spans.len();
                    let arguments = values
                        .split_off(values.len() - count)
                        .into_iter()
                        .zip(spans)
                        .map(|((ty, _), span)| (ty, span))
                        .collect();
                    values.push((
                        builtin
                            .parameterized_type(arguments, span)
                            .map_err(|error| error.at(span))?,
                        true,
                    ));
                }
                Work::Rebuild(original, count) => {
                    let children = values.split_off(values.len() - count);
                    let changed = children.iter().any(|(_, changed)| *changed);
                    if changed {
                        let mut children = children.into_iter().map(|(ty, _)| ty);
                        let result = original.map_children(|_| {
                            Ok::<_, ResolutionFailure>(children.next().expect("type child"))
                        })?;
                        values.push((result, true));
                    } else {
                        values.push((original, false));
                    }
                }
                Work::Shared(original, key) => {
                    let (value, changed) = values.pop().expect("shared type result");
                    let value = if changed {
                        value
                            .with_optional_source_section(original.source_section())
                            .shared()
                    } else {
                        original.clone()
                    };
                    memo.insert(key, (original, value.clone(), changed));
                    values.push((value, changed));
                }
                Work::Alias(id, count, _caller, span, use_origin) => {
                    let arguments: Vec<_> = values
                        .split_off(values.len() - count)
                        .into_iter()
                        .map(|(ty, _)| ty)
                        .collect();
                    let alias = self.heap.get(id)?;
                    if !alias.type_alias_initialized() {
                        return Err(RuntimeError::new(
                            ErrorKind::Cycle,
                            "Type alias definitions must not be cyclic.",
                        )
                        .at(span)
                        .into());
                    }
                    // Only BuiltinTypeAlias creates initialized alias values
                    // without an authored declaration. Declared resolution in
                    // the pinned VM selects intrinsic nodes for these base
                    // aliases; user aliases with the same name retain their
                    // declaration/recipe and never enter this branch.
                    if alias.type_alias_declaration().is_none() {
                        let name = alias
                            .type_alias()
                            .and_then(PklString::as_str)
                            .ok_or_else(|| invalid("builtin alias name missing or not scalar"))?;
                        let ty = match name {
                            "NonNull" => TypeCheck::NonNull,
                            "Int8" | "Int16" | "Int32" | "UInt8" | "UInt16" | "UInt32" | "UInt" => {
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
                                    name: name.into(),
                                    min,
                                    max,
                                }
                            }
                            _ => return Err(invalid("unrecognized builtin alias").into()),
                        };
                        // Work::Alias runs after its argument visits, matching
                        // TypeAliasTypeNode's check after resolving arguments.
                        if !arguments.is_empty() {
                            return Err(RuntimeError::new(
                                ErrorKind::Type,
                                expected_type_arguments_msg(0, arguments.len()),
                            )
                            .at(span)
                            .into());
                        }
                        values.push((ty, true));
                        continue;
                    }
                    let declaration = alias
                        .type_alias_declaration()
                        .expect("authored alias declaration");
                    let metadata = self
                        .program
                        .alias_definition(declaration)
                        .ok_or_else(|| invalid("resolved alias recipe missing"))?;
                    if !arguments.is_empty() && arguments.len() != metadata.parameters.len() {
                        return Err(RuntimeError::new(
                            ErrorKind::Type,
                            expected_type_arguments_msg(metadata.parameters.len(), arguments.len()),
                        )
                        .at(span)
                        .into());
                    }
                    let mut lexical = alias.environment.clone();
                    for (index, name) in metadata.parameters.iter().enumerate() {
                        lexical.type_arguments.insert(
                            (declaration, name.clone()),
                            arguments.get(index).cloned().unwrap_or(TypeCheck::Unknown),
                        );
                    }
                    let body = metadata.body.substituted(&lexical)?;
                    alias_depth += 1;
                    if alias_depth > MAX_TYPE_COMPILE_DEPTH {
                        return Err(RuntimeError::new(
                            ErrorKind::Type,
                            "Type expression exceeds maximum nesting depth.",
                        )
                        .at(span)
                        .into());
                    }
                    let context = (next_context, Arc::new(lexical));
                    next_context += 1;
                    work.push(Work::ExpandedAlias {
                        declaration,
                        name: alias.type_alias().cloned().expect("alias name"),
                        arguments,
                        origin: metadata.origin.clone(),
                        use_origin,
                    });
                    work.push(Work::Visit(body, context));
                }
                Work::ExpandedAlias {
                    declaration,
                    name,
                    arguments,
                    origin,
                    use_origin,
                } => {
                    alias_depth = alias_depth.saturating_sub(1);
                    let (expanded, _) = values.pop().expect("alias expansion");
                    values.push((
                        TypeCheck::NamedAlias {
                            declaration,
                            name,
                            arguments,
                            expanded: Box::new(expanded),
                            default_origin: if self.program.base_mixin_declaration
                                == Some(declaration)
                            {
                                use_origin.or(Some(origin)).map(Box::new)
                            } else {
                                Some(Box::new(origin))
                            },
                        },
                        true,
                    ));
                }
            }
        }
        Ok(values.pop().expect("materialized type").0)
    }

    fn self_type_for_value(&self, value: &Value) -> Result<TypeCheck, RuntimeError> {
        if value.is_null() {
            return Ok(TypeCheck::Null);
        }
        Ok(match value {
            Value::Null | Value::NullWithDefault(_) => TypeCheck::Null,
            Value::Bool(_) => TypeCheck::Boolean,
            Value::Int(_) => TypeCheck::Int,
            Value::Float(_) => TypeCheck::Float,
            Value::String(_) => TypeCheck::String,
            Value::Duration(_) => TypeCheck::Duration,
            Value::DataSize(_) => classes::named_type("DataSize").expect("DataSize type"),
            Value::Bytes(_) => TypeCheck::Bytes,
            Value::Regex(_) => classes::named_type("Regex").expect("Regex type"),
            Value::IntSeq(_) => classes::named_type("IntSeq").expect("IntSeq type"),
            Value::Class(_) => TypeCheck::MetaClass("Class".into()),
            Value::TypeAlias(_) => TypeCheck::MetaClass("TypeAlias".into()),
            Value::Function(_) => TypeCheck::Function {
                parameters: None,
                result: Box::new(TypeCheck::Unknown),
                syntax: false,
                parameterized: false,
            },
            Value::Object(id) => {
                if let Some(class_id) = self.heap.object_class(*id)? {
                    let class = self.heap.class_definition(class_id)?;
                    classes::specialized_type(class.module.as_ref(), &class.name).unwrap_or_else(
                        || TypeCheck::Class {
                            module: class.module.clone(),
                            id: class.id,
                            name: class.name.clone(),
                        },
                    )
                } else {
                    let object = self.heap.get(*id)?;
                    if object.pair().is_some() {
                        TypeCheck::Pair {
                            arguments: Vec::new(),
                        }
                    } else {
                        TypeCheck::Collection(object.collection_kind)
                    }
                }
            }
        })
    }

    /// Resolve an inherited property's declared type against its declaring
    /// owner's environment, caching final non-generic results as `Shared`.
    pub(super) fn resolve_property_type(
        &mut self,
        declaration: usize,
        owner: ObjectId,
        ty: &TypeCheck,
    ) -> Option<TypeCheck> {
        if !ty.has_declared() {
            return None;
        }
        if let Some(cached) = self.resolved_property_types.get(&(declaration, owner)) {
            return Some(cached.clone());
        }
        let owner_obj = self.heap.get(owner).ok()?;
        if !owner_obj.environment.type_arguments.is_empty()
            || !owner_obj.environment.method_type_arguments.is_empty()
        {
            return None;
        }
        let fallback_env;
        let env = if owner_obj.environment.scopes.is_empty() {
            let mut env = owner_obj.environment.clone();
            env.scopes = crate::heap::ScopeList::from_single(Scope {
                receiver: owner,
                owner,
            });
            fallback_env = env;
            &fallback_env
        } else {
            &owner_obj.environment
        };
        let mut final_type = true;
        match self.materialize_type(ty, env, false, false, &mut final_type) {
            Ok(resolved) if final_type => {
                let shared = resolved.shared();
                self.resolved_property_types
                    .insert((declaration, owner), shared.clone());
                Some(shared)
            }
            Ok(_) | Err(_) => None,
        }
    }

    /// A caller retains its own work item while the ordinary member/import
    /// continuation resolves the next declaration.
    pub(super) fn resolve_runtime_type(
        &mut self,
        ty: &TypeCheck,
        environment: &Environment,
        for_default: bool,
    ) -> Result<Option<TypeCheck>, RuntimeError> {
        self.resolve_runtime_type_retry(ty, environment, for_default, false)
    }

    /// Resolve exported declaration metadata while preserving the read site's
    /// operands. Rewind only after successful resolution, keeping a failing
    /// declaration's caller at its original source instruction.
    pub(super) fn resolve_metadata_type(
        &mut self,
        ty: &TypeCheck,
        environment: &Environment,
    ) -> Result<Option<TypeCheck>, RuntimeError> {
        self.resolve_runtime_type_retry(ty, environment, false, true)
    }

    fn resolve_runtime_type_retry(
        &mut self,
        ty: &TypeCheck,
        environment: &Environment,
        for_default: bool,
        retry_instruction: bool,
    ) -> Result<Option<TypeCheck>, RuntimeError> {
        if !ty.has_declared() {
            return Ok(Some(ty.clone()));
        }
        match self.materialize_type(ty, environment, for_default, false, &mut true) {
            Ok(resolved) => Ok(Some(resolved)),
            Err(ResolutionFailure::Error(error)) => Err(error),
            Err(ResolutionFailure::Need(need)) => {
                self.begin_declared_type(*need, retry_instruction)?;
                Ok(None)
            }
        }
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn resolve_instruction_types(
        &mut self,
        mut instruction: Instruction,
    ) -> Result<Option<Instruction>, RuntimeError> {
        if matches!(
            instruction,
            Instruction::ResolvedInferredParent { cache: true, .. }
                | Instruction::GenericConstructorParent { cache: true, .. }
        ) {
            let frame = self.frames.last().expect("inferred parent frame");
            if let Some(value) = self.type_parent_defaults.get(&(frame.block, frame.pc - 1)) {
                return Ok(Some(Instruction::Constant(value.clone())));
            }
        }
        let for_default = matches!(
            instruction,
            Instruction::ResolvedDefault { .. }
                | Instruction::ResolvedInferredParent { .. }
                | Instruction::GenericConstructorParent { .. }
                | Instruction::SetCollectionTypeDefault { .. }
        );
        let for_static_class = matches!(
            instruction,
            Instruction::ResolvedClass(_) | Instruction::ResolvedSupertype { .. }
        );
        let mut final_type = true;
        let ty = match &mut instruction {
            Instruction::ResolveType(ty)
            | Instruction::ResolvedClass(ty)
            | Instruction::ResolvedSupertype { ty, .. }
            | Instruction::BuiltinClass(ty)
            | Instruction::BindLocal { ty, .. }
            | Instruction::CheckType(ty)
            | Instruction::CheckTypeIfGenericArgs(ty)
            | Instruction::TestType(ty)
            | Instruction::ResolvedDefault { ty, .. }
            | Instruction::ResolvedInferredParent { ty, .. }
            | Instruction::ValidateTypeArguments { ty, .. }
            | Instruction::GenericConstructorParent { ty, .. }
            | Instruction::SetCollectionTypeDefault { ty, .. } => ty,
            _ => return Ok(Some(instruction)),
        };
        if !ty.has_declared() {
            return Ok(Some(instruction));
        }
        let (block, pc, env_type_args_empty) = {
            let frame = self.frames.last().expect("type instruction");
            (
                frame.block,
                frame.pc.saturating_sub(1),
                frame.environment.type_arguments.is_empty()
                    && frame.environment.method_type_arguments.is_empty(),
            )
        };
        let cache_key = if env_type_args_empty {
            let environment = &self.frames.last().expect("type instruction").environment;
            self.declaring_module(environment, false)
                .ok()
                .map(|owner| (block, pc, owner, for_default))
        } else {
            None
        };
        if let Some(key) = cache_key
            && let Some(cached) = self.resolved_instruction_types.get(&key)
        {
            **ty = cached.clone();
            return Ok(Some(instruction));
        }
        let environment = &self.frames.last().expect("type instruction").environment;
        match self.materialize_type(
            ty,
            environment,
            for_default,
            for_static_class,
            &mut final_type,
        ) {
            Ok(resolved) => {
                if final_type && let Some(key) = cache_key {
                    let shared = resolved.shared();
                    self.resolved_instruction_types.insert(key, shared.clone());
                    **ty = shared;
                } else {
                    **ty = resolved;
                }
            }
            Err(ResolutionFailure::Error(error)) => return Err(error),
            Err(ResolutionFailure::Need(need)) => {
                self.begin_declared_type(*need, true)?;
                return Ok(None);
            }
        }
        if !final_type {
            match &mut instruction {
                Instruction::GenericConstructorParent { cache, .. } => *cache = false,
                Instruction::ResolvedInferredParent {
                    cache,
                    object_method,
                    ..
                } if !*object_method => *cache = false,
                _ => {}
            }
        }
        Ok(Some(instruction))
    }

    /// Select an authored declaration in one module, without virtual property
    /// lookup or evaluation. Both executable types and mirror recipes use this
    /// boundary; class value properties are never part of this namespace.
    pub(super) fn declared_type_member(
        &self,
        owner: ObjectId,
        name: &PklString,
        local: bool,
        allow_import: bool,
        span: Span,
    ) -> Result<Option<Member>, RuntimeError> {
        let member = self
            .heap
            .get(owner)?
            .members
            .iter()
            .find(|member| member.local == local && !member.method && member.name == *name);
        if let Some(member) = member
            && !member.definition()
            && !(allow_import && member.import() && !member.glob())
        {
            return Err(RuntimeError::new(
                ErrorKind::Type,
                PklString::from("Expected `")
                    .concat(name)
                    .concat(&"` to be a type, but it is not.".into()),
            )
            .at(span));
        }
        Ok(member.cloned())
    }

    pub(super) fn declared_type_import(
        &self,
        owner: ObjectId,
        name: &PklString,
        span: Span,
    ) -> Result<Member, RuntimeError> {
        let member = self
            .heap
            .get(owner)?
            .members
            .iter()
            .find(|member| member.local && !member.method && member.name == *name)
            .cloned()
            .ok_or_else(|| {
                RuntimeError::new(
                    ErrorKind::Type,
                    PklString::from("Cannot find module import `")
                        .concat(name)
                        .concat(&"`.".into()),
                )
                .at(span)
            })?;
        if !member.import() {
            return Err(RuntimeError::new(
                ErrorKind::Type,
                PklString::from("Expected `")
                    .concat(name)
                    .concat(&"` to be a module import, but it is not.".into()),
            )
            .at(span));
        }
        if member.glob() {
            return Err(RuntimeError::new(
                ErrorKind::Type,
                PklString::from("Expected `")
                    .concat(name)
                    .concat(&"` to be a type, but it is not.".into()),
            )
            .at(span));
        }
        Ok(member)
    }

    /// Named module declarations denote their prototype class. Amending module
    /// values and arbitrary objects are not named module types (keyword `module`
    /// has its separate receiver-dependent resolution path).
    pub(super) fn declared_module_class(
        &self,
        id: ObjectId,
        span: Span,
    ) -> Result<ObjectId, RuntimeError> {
        let object = self.heap.get(id)?;
        let class = self
            .heap
            .object_class(id)?
            .ok_or_else(|| invalid("module type has no class"))?;
        if !object.is_module || object.class_definition.is_none() {
            let name = &self.heap.class_definition(class)?.name;
            return Err(RuntimeError::new(
                ErrorKind::Type,
                PklString::from("Module `").concat(name).concat(
                    &"` cannot be extended or used as type because it amends another module."
                        .into(),
                ),
            )
            .at(span));
        }
        Ok(class)
    }

    fn begin_declared_type(
        &mut self,
        need: Need,
        retry_instruction: bool,
    ) -> Result<(), RuntimeError> {
        let recipe = self.program.type_recipes[need.recipe].clone();
        if let Some(error) = recipe.failure {
            return Err(error);
        }
        match recipe.kind {
            TypeRecipeKind::Module => {
                // Pkl 0.33.0 (#1936): UnresolvedTypeNode.Module chooses finality
                // from the declaring owner module (GetModuleOwnerNode), NOT the
                // runtime receiver.
                let value = self.reference_get_class(&Value::Object(need.owner))?;
                let class_id = value.heap_id().expect("module class");
                let class = self.heap.class_definition(class_id)?;
                let value = if class.open || class.abstract_ {
                    DeclarationValue::ModuleSelf(class_id)
                } else {
                    DeclarationValue::Value(value)
                };
                Arc::make_mut(&mut self.resolved_declarations)
                    .insert((need.recipe, need.owner), value);
                self.declaration_roots_dirty = true;
                if retry_instruction {
                    self.frames.last_mut().expect("type frame").pc -= 1;
                }
                return Ok(());
            }
            TypeRecipeKind::This {
                custom_this,
                enclosing_class,
            } => {
                if let Some((class_name, local)) = enclosing_class {
                    let owner = need.owner;
                    self.frames
                        .last_mut()
                        .expect("type resolution frame")
                        .type_resolution = Some(Box::new(DeclaredRun {
                        need,
                        phase: Phase::Type,
                        retry_instruction,
                        imported: None,
                    }));
                    return self.force(owner, owner, class_name, local, true, false);
                }
                let receiver = need
                    .this_receiver
                    .ok_or_else(|| invalid("this type receiver"))?;
                let value = self.reference_get_class(&receiver)?;
                let class_id = value.heap_id().expect("this class");
                let class = self.heap.class_definition(class_id)?;
                let value = if class.open || class.abstract_ {
                    DeclarationValue::ThisSelf {
                        declared_class: class_id,
                        custom_this,
                    }
                } else {
                    DeclarationValue::Value(value)
                };
                if custom_this {
                    self.custom_this_declarations
                        .insert((need.recipe, need.owner, need.custom_this_site), value);
                } else {
                    Arc::make_mut(&mut self.resolved_declarations)
                        .insert((need.recipe, need.owner), value);
                }
                self.declaration_roots_dirty = true;
                if retry_instruction {
                    self.frames.last_mut().expect("type frame").pc -= 1;
                }
                return Ok(());
            }
            TypeRecipeKind::Named => {}
        }
        if recipe.path.len() == 1 {
            let name = recipe.path[0].clone();
            let mut owner = Some(need.owner);
            let mut first = true;
            while let Some(id) = owner {
                let local_member = if first {
                    self.declared_type_member(id, &name, true, true, recipe.span)?
                } else {
                    None
                };
                let member = if local_member.is_some() {
                    local_member
                } else {
                    self.declared_type_member(id, &name, false, true, recipe.span)?
                };
                if let Some(member) = member {
                    let local = member.local;
                    self.frames
                        .last_mut()
                        .expect("type resolution frame")
                        .type_resolution = Some(Box::new(DeclaredRun {
                        need,
                        phase: Phase::Type,
                        retry_instruction,
                        imported: None,
                    }));
                    return self.force(id, id, name, local, true, false);
                }
                if first && let Some(fallback) = &recipe.builtin {
                    Arc::make_mut(&mut self.resolved_declarations).insert(
                        (need.recipe, need.owner),
                        DeclarationValue::Builtin(
                            fallback.clone().map_err(|error| error.at(recipe.span))?,
                        ),
                    );
                    self.declaration_roots_dirty = true;
                    if retry_instruction {
                        self.frames.last_mut().expect("type frame").pc -= 1;
                    }
                    return Ok(());
                }
                first = false;
                owner = self.heap.get(id)?.parent;
            }
            // Unit types are authored base aliases. Resolve their retained
            // declaration after lexical/user parents, preserving its union's
            // source section instead of constructing a source-less substitute.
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
            ) && let Some(modules::CachedModule::Value(base)) =
                self.modules_stdlib.get("pkl:base")
            {
                let base = *base;
                self.frames
                    .last_mut()
                    .expect("type resolution frame")
                    .type_resolution = Some(Box::new(DeclaredRun {
                    need,
                    phase: Phase::Type,
                    retry_instruction,
                    imported: None,
                }));
                return self.force(base, base, name, false, true, false);
            }
            return Err(RuntimeError::new(
                ErrorKind::MissingType,
                PklString::from("Cannot find type `")
                    .concat(&name)
                    .concat(&"`.".into()),
            )
            .at(recipe.span));
        }
        let import = recipe
            .path
            .first()
            .ok_or_else(|| invalid("empty declared type path"))?;
        let owner = need.owner;
        self.declared_type_import(owner, import, recipe.names[0])?;
        self.frames
            .last_mut()
            .expect("type resolution frame")
            .type_resolution = Some(Box::new(DeclaredRun {
            need,
            phase: Phase::Import,
            retry_instruction,
            imported: None,
        }));
        self.force(owner, owner, import.clone(), true, true, false)
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn step_declared_type(&mut self) -> Result<(), RuntimeError> {
        let mut run = self
            .frames
            .last_mut()
            .expect("type resolution frame")
            .type_resolution
            .take()
            .expect("declared type run");
        match run.phase {
            Phase::Import => {
                let module = self.pop()?.as_object()?;
                run.imported = Some(module);
                let recipe = &self.program.type_recipes[run.need.recipe];
                if self.heap.get(module)?.ref_module()
                    && let Some(reference) = &recipe.reference
                {
                    Arc::make_mut(&mut self.resolved_declarations).insert(
                        (run.need.recipe, run.need.owner),
                        DeclarationValue::Builtin(reference.clone().map_err(|mut error| {
                            if !error.frames.is_empty() {
                                error.unavailable_origin = true;
                            }
                            error.at(recipe.span)
                        })?),
                    );
                    self.declaration_roots_dirty = true;
                    if run.retry_instruction {
                        self.frames.last_mut().expect("type frame").pc -= 1;
                    }
                    return Ok(());
                }
                let name = recipe
                    .path
                    .get(1)
                    .ok_or_else(|| invalid("qualified type suffix missing"))?
                    .clone();
                let mut owner = Some(module);
                while let Some(id) = owner {
                    let object = self.heap.get(id)?;
                    if self
                        .declared_type_member(
                            id,
                            &name,
                            false,
                            false,
                            Span::new(
                                recipe.names[0].start,
                                recipe.names.last().expect("qualified type name").end,
                            ),
                        )?
                        .is_some()
                    {
                        run.phase = Phase::Type;
                        self.frames.last_mut().unwrap().type_resolution = Some(run);
                        return self.force(id, id, name, false, true, false);
                    }
                    owner = object.parent;
                }
                let module_name = self
                    .heap
                    .get(module)?
                    .module_unit
                    .and_then(|id| self.program.units.get(id.0 as usize))
                    .map_or(&self.program.module_name, |unit| &unit.name);
                return Err(RuntimeError::new(
                    ErrorKind::Type,
                    PklString::from("Cannot find type `")
                        .concat(&name)
                        .concat(&"` in module `".into())
                        .concat(module_name)
                        .concat(&"`.".into()),
                )
                .at(recipe.names[1]));
            }
            Phase::Type => {
                let value = self.pop()?;
                let decl_value = if let TypeRecipeKind::This { custom_this, .. } =
                    &self.program.type_recipes[run.need.recipe].kind
                {
                    let Value::Class(class_id) = value else {
                        return Err(invalid("this enclosing class is not a class"));
                    };
                    let class = self.heap.class_definition(class_id)?;
                    if class.open || class.abstract_ {
                        DeclarationValue::ThisSelf {
                            declared_class: class_id,
                            custom_this: *custom_this,
                        }
                    } else {
                        DeclarationValue::Value(Value::Class(class_id))
                    }
                } else {
                    DeclarationValue::Value(value)
                };
                Arc::make_mut(&mut self.resolved_declarations)
                    .insert((run.need.recipe, run.need.owner), decl_value);
                self.declaration_roots_dirty = true;
                if run.retry_instruction {
                    self.frames.last_mut().unwrap().pc -= 1;
                }
            }
            Phase::ClassMaterialize => {
                let _ = self.pop()?;
                if run.retry_instruction {
                    self.frames.last_mut().unwrap().pc -= 1;
                }
            }
        }
        Ok(())
    }

    /// Forces a same-unit declared class onto the heap when referenced solely via a
    /// compile-time `TypeCheck::Class` (e.g. a generic method type argument `Reference<D, Box>`).
    /// Returns `Ok(true)` if an asynchronous frame was pushed (caller should retry via `Pending`),
    /// or `Ok(false)` if completed synchronously or the declaration is not registered.
    pub(super) fn materialize_declared_class(
        &mut self,
        class_id: usize,
    ) -> Result<bool, RuntimeError> {
        let Some((unit, name, local)) = self.program.class_declaration(class_id).cloned() else {
            return Ok(false);
        };
        let Some(module_obj) = self.heap.find_module(unit) else {
            return Ok(false);
        };
        let caller_len = self.frames.len();
        self.force(module_obj, module_obj, name, local, true, false)?;
        if self.frames.len() > caller_len {
            self.frames[caller_len - 1].type_resolution = Some(Box::new(DeclaredRun {
                need: Need {
                    recipe: 0,
                    owner: module_obj,
                    module_receiver: None,
                    this_receiver: None,
                    custom_this_site: None,
                },
                phase: Phase::ClassMaterialize,
                retry_instruction: true,
                imported: None,
            }));
            Ok(true)
        } else {
            let _ = self.pop()?;
            Ok(false)
        }
    }
}

impl Compiler<'_> {
    pub(super) fn seed_recipe_caches(
        program: &Program,
        unit: crate::modules::UnitId,
    ) -> (
        crate::heap::FastMap<Span, usize>,
        crate::heap::FastMap<Span, usize>,
        crate::heap::FastMap<Span, usize>,
    ) {
        let mut declared = crate::heap::FastMap::default();
        let mut module = crate::heap::FastMap::default();
        let mut this = crate::heap::FastMap::default();
        for (id, recipe) in program.type_recipes.iter_with_ids() {
            if recipe.unit == unit {
                match recipe.kind {
                    TypeRecipeKind::Module if recipe.failure.is_none() => {
                        module.entry(recipe.span).or_insert(id);
                    }
                    TypeRecipeKind::This { .. } if recipe.failure.is_none() => {
                        this.entry(recipe.span).or_insert(id);
                    }
                    _ => {
                        declared.entry(recipe.span).or_insert(id);
                    }
                }
            }
        }
        (declared, module, this)
    }

    pub(super) fn deferred_type_error(
        &mut self,
        error: RuntimeError,
        span: Span,
    ) -> Result<TypeCheck, RuntimeError> {
        let recipe = self.program.type_recipes.try_push(TypeRecipe {
            unit: self.unit,
            kind: TypeRecipeKind::Named,
            path: Vec::new(),
            names: Vec::new(),
            span,
            argument_spans: Vec::new(),
            builtin: None,
            reference: None,
            failure: Some(error.at(span)),
        })?;
        Ok(TypeCheck::Declared {
            recipe,
            arguments: Vec::new(),
        })
    }

    pub(super) fn module_type(&mut self, span: Span) -> Result<TypeCheck, RuntimeError> {
        let recipe = if let Some(&id) = self.module_recipes.get(&span) {
            id
        } else {
            let id = self.program.type_recipes.try_push(TypeRecipe {
                unit: self.unit,
                kind: TypeRecipeKind::Module,
                path: Vec::new(),
                names: Vec::new(),
                span,
                argument_spans: Vec::new(),
                builtin: None,
                reference: None,
                failure: None,
            })?;
            self.module_recipes.insert(span, id);
            id
        };
        Ok(TypeCheck::Declared {
            recipe,
            arguments: Vec::new(),
        })
    }

    pub(super) fn this_type(&mut self, span: Span) -> Result<TypeCheck, RuntimeError> {
        let recipe = if let Some(&id) = self.this_recipes.get(&span) {
            id
        } else {
            let custom_this = self.resolved.custom_this.contains(&span);
            let enclosing_class = self.resolved.this_type_classes.get(&span).cloned();
            let id = self.program.type_recipes.try_push(TypeRecipe {
                unit: self.unit,
                kind: TypeRecipeKind::This {
                    custom_this,
                    enclosing_class,
                },
                path: Vec::new(),
                names: Vec::new(),
                span,
                argument_spans: Vec::new(),
                builtin: None,
                reference: None,
                failure: None,
            })?;
            self.this_recipes.insert(span, id);
            id
        };
        Ok(TypeCheck::Declared {
            recipe,
            arguments: Vec::new(),
        })
    }

    pub(super) fn declared_type(
        &mut self,
        ty: &crate::syntax::Type,
        arguments: Vec<TypeCheck>,
    ) -> Result<TypeCheck, RuntimeError> {
        let crate::syntax::TypeKind::Named {
            path,
            name_spans,
            arguments: actuals,
        } = &ty.kind
        else {
            unreachable!()
        };
        let recipe = match self.declared_recipes.get(&ty.span).copied() {
            Some(id) if self.program.type_recipes[id].path.iter().eq(path.iter()) => Some(id),
            Some(_) => self
                .program
                .type_recipes
                .iter_with_ids()
                .find(|(_, recipe)| {
                    recipe.unit == self.unit
                        && recipe.kind == TypeRecipeKind::Named
                        && recipe.span == ty.span
                        && recipe.path.iter().eq(path.iter())
                })
                .map(|(id, _)| id),
            None => None,
        };
        let recipe = match recipe {
            Some(id) => id,
            None => {
                let id = self.program.type_recipes.try_push(TypeRecipe {
                    unit: self.unit,
                    kind: TypeRecipeKind::Named,
                    path: path.clone(),
                    names: name_spans.clone(),
                    span: ty.span,
                    argument_spans: actuals.iter().map(|argument| argument.span).collect(),
                    builtin: None,
                    reference: None,
                    failure: None,
                })?;
                self.declared_recipes.entry(ty.span).or_insert(id);
                id
            }
        };
        Ok(TypeCheck::Declared { recipe, arguments })
    }
}

impl Vm {
    fn check_class_type_arity(
        &self,
        class: ObjectId,
        actual: usize,
        span: Span,
    ) -> Result<Option<classes::BuiltinClass>, RuntimeError> {
        let builtin = self.canonical_type_class(class)?;
        let expected = builtin.map_or(0, classes::BuiltinClass::type_parameter_count);
        if actual != expected {
            return Err(RuntimeError::new(
                ErrorKind::Type,
                expected_type_arguments_msg(expected, actual),
            )
            .at(span));
        }
        Ok(builtin)
    }

    fn prepare_type_arguments(&mut self, recipe: usize, end: usize) -> Result<(), RuntimeError> {
        let owner = self.declaring_module(
            &self.frames.last().expect("type argument frame").environment,
            false,
        )?;
        let Some(value) = self.resolved_declarations.get(&(recipe, owner)) else {
            return self.begin_declared_type(
                Need {
                    recipe,
                    owner,
                    module_receiver: None,
                    this_receiver: None,
                    custom_this_site: None,
                },
                true,
            );
        };
        let definition = &self.program.type_recipes[recipe];
        match value {
            DeclarationValue::Value(Value::Class(class)) => {
                let _ = end;
                self.check_class_type_arity(
                    *class,
                    definition.argument_spans.len(),
                    definition.span,
                )?;
            }
            DeclarationValue::Value(Value::Object(module)) => {
                let class = collections::typed_class(&self.heap, *module)?
                    .ok_or_else(|| invalid("module type has no class"))?;
                return Err(RuntimeError::new(
                    ErrorKind::Type,
                    PklString::from("Class `")
                        .concat(&class.name)
                        .concat(&"` does not have type parameters.".into()),
                )
                .at(definition.argument_spans[0]));
            }
            // Alias arguments resolve before alias arity/initialization checks.
            // Ref bindings have already admitted the actual imported module.
            DeclarationValue::Value(Value::TypeAlias(_)) | DeclarationValue::Builtin(_) => {}
            _ => return Err(invalid("invalid parameterized type declaration")),
        }
        Ok(())
    }

    /// Type substitution and validation have their own bounded native frame.
    /// Keeping them outside the general opcode match avoids retaining that
    /// match's debug-build temporaries during nested type metadata operations.
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn type_instruction(
        &mut self,
        instruction: Instruction,
    ) -> Result<(), RuntimeError> {
        match instruction {
            Instruction::PrepareTypeArguments { recipe, end } => {
                self.prepare_type_arguments(recipe, end)?;
            }
            Instruction::ValidateTypeArguments { ty, aliases } => {
                let frame = self.frames.last().expect("active frame");
                let ty = ty.substituted(&frame.environment)?;
                let span = self
                    .program
                    .metadata
                    .get(frame.block)
                    .and_then(|metadata| metadata.spans.get(frame.pc.saturating_sub(1)))
                    .copied()
                    .flatten()
                    .unwrap_or(Span::new(0, 0));
                ty.validate_reference_arguments(span, &aliases, &self.program.constraint_origins)?;
            }
            Instruction::BuiltinClass(ty) => {
                let ty = ty.substituted(&self.frames.last().expect("active frame").environment)?;
                let value = self.builtin_class(ty);
                self.stack.push(value);
            }
            Instruction::TestType(ty) => {
                let value = self.pop()?;
                self.begin_type(*ty, value, TypeDestination::Test, Vec::new())?;
            }
            Instruction::ResolveType(_) => {}
            Instruction::ResolvedSupertype { ty, label } => {
                if classes::BuiltinClass::from_type(&ty).is_some() {
                    let value = self.builtin_class(*ty);
                    self.stack.push(value);
                    return Ok(());
                }
                let TypeCheck::Class { id, .. } = ty.unaliased() else {
                    return Err(invalid_supertype(&label));
                };
                let class = self
                    .heap
                    .find_class(*id)
                    .ok_or_else(|| invalid("missing resolved class"))?;
                self.stack.push(Value::Class(class));
            }
            Instruction::ResolvedClass(ty) => {
                if classes::BuiltinClass::from_type(&ty).is_some() {
                    let value = self.builtin_class(*ty);
                    self.stack.push(value);
                    return Ok(());
                }
                let TypeCheck::Class { id, .. } = ty.unaliased() else {
                    return Err(RuntimeError::new(ErrorKind::Type, "Expected a class type."));
                };
                let class = self
                    .heap
                    .find_class(*id)
                    .ok_or_else(|| invalid("missing resolved class"))?;
                self.stack.push(Value::Class(class));
            }
            Instruction::ResolvedDefault { ty, origin } => {
                self.frames
                    .last_mut()
                    .expect("default frame")
                    .generic_default = Some(Box::new(generics::GenericDefaultRun::stack(
                    *ty,
                    origin.map(|o| *o),
                )));
            }
            Instruction::ResolvedInferredParent {
                ty,
                return_type,
                origin,
                cache,
                ..
            } => {
                let frame = self.frames.last_mut().expect("inferred parent frame");
                let ty = ty.substituted(&frame.environment)?;
                let cache = (cache && !ty.contains_method_parameter())
                    .then_some((frame.block, frame.pc - 1));
                let origin = origin.map(|o| *o);
                let run = match return_type {
                    Some(source) => {
                        generics::GenericDefaultRun::constructor(ty, *source, origin, cache)
                    }
                    None => generics::GenericDefaultRun::inferred_parent(ty, origin, cache),
                };
                frame.generic_default = Some(Box::new(run));
            }
            Instruction::ResolveClassType { name, local } => {
                let frame = self.frames.last().expect("active frame");
                let module = match frame.environment.scopes.last() {
                    // ResolveSimpleDeclaredTypeNode starts at the enclosing
                    // lexical module, even when this member is inherited by a
                    // different receiver. Local declarations are not overrides.
                    Some(_) => self.declaring_module(&frame.environment, false)?,
                    None => self
                        .stack
                        .first()
                        .ok_or_else(|| invalid("missing module for type resolution"))?
                        .as_object()?,
                };
                self.force(module, module, name, local, true, false)?;
            }
            Instruction::BindLocal { depth, ty } => {
                let policy = identity::SlotPolicy::from_type(&ty);
                let value = self.pop()?;
                if let TypeCheck::MethodParameter { block, index, .. } = ty.resolved()
                    && !self
                        .frames
                        .last()
                        .expect("active frame")
                        .environment
                        .method_type_arguments
                        .contains_key(&(*block, *index))
                {
                    self.bind_local(depth, policy, value)?;
                    return Ok(());
                }
                self.begin_type(
                    *ty,
                    value,
                    TypeDestination::Local { depth, policy },
                    Vec::new(),
                )?;
            }
            Instruction::CheckType(ty) => {
                let frame = self.frames.last().expect("active frame");
                if self
                    .program
                    .metadata
                    .get(frame.block)
                    .is_some_and(|metadata| {
                        metadata.property_typecheck == Some(frame.pc.saturating_sub(1))
                    })
                    && frame
                        .force
                        .as_ref()
                        .is_some_and(|force| force.skip_typecheck)
                {
                    return Ok(());
                }
                let value = self.pop()?;
                self.begin_type(*ty, value, TypeDestination::Stack, Vec::new())?;
            }
            Instruction::CheckTypeIfGenericArgs(ty) => {
                let frame = self.frames.last().expect("active frame");
                if frame
                    .environment
                    .method_type_arguments
                    .contains_key(&(frame.block, 0))
                {
                    let value = self.pop()?;
                    self.begin_type(*ty, value, TypeDestination::Stack, Vec::new())?;
                }
            }
            _ => return Err(invalid("not a type instruction")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_shared_type_dags_materialize_and_drop_on_a_small_stack() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut program = Program::new(Vec::new());
                program.type_recipes.push(TypeRecipe {
                    unit: crate::modules::UnitId(0),
                    kind: TypeRecipeKind::Named,
                    path: vec!["C".into()],
                    names: vec![Span::new(0, 1)],
                    span: Span::new(0, 1),
                    argument_spans: Vec::new(),
                    builtin: None,
                    reference: None,
                    failure: None,
                });
                let mut vm = Vm::new(Arc::new(program));
                let owner = vm.heap.allocate(Object {
                    is_module: true,
                    ..Object::default()
                });
                let class = vm.heap.allocate(Object {
                    class_definition: Some(Box::new(Class {
                        id: 42,
                        module: Some("owner".into()),
                        origin_uri: None,
                        name: "C".into(),
                        open: false,
                        abstract_: false,
                    })),
                    ..Object::default()
                });
                let class = vm.heap.allocate_class(class);
                Arc::make_mut(&mut vm.resolved_declarations)
                    .insert((0, owner), DeclarationValue::Value(Value::Class(class)));
                let environment = Environment {
                    scopes: crate::heap::ScopeList::from_single(Scope {
                        receiver: owner,
                        owner,
                    }),
                    ..Environment::default()
                };
                for shape in [0, 1, 2] {
                    let mut ty = TypeCheck::Declared {
                        recipe: 0,
                        arguments: Vec::new(),
                    }
                    .shared();
                    for _ in 0..20_000 {
                        ty = if shape == 1 {
                            TypeCheck::ParameterizedCollection {
                                kind: crate::heap::CollectionKind::Mapping,
                                arguments: vec![
                                    (ty.clone(), Span::new(0, 0)),
                                    (ty, Span::new(0, 0)),
                                ],
                            }
                        } else if shape == 2 {
                            TypeCheck::VarArgs {
                                element: Box::new(ty),
                                span: Span::new(0, 0),
                            }
                        } else {
                            TypeCheck::Nullable(Box::new(ty))
                        }
                        .shared();
                    }
                    assert!(ty.has_declared());
                    let result =
                        match vm.materialize_type(&ty, &environment, false, false, &mut true) {
                            Ok(result) => result,
                            Err(_) => panic!("cached declaration should resolve"),
                        };
                    assert!(!result.has_declared());
                    let mut node = &result;
                    for _ in 0..20_000 {
                        node = if shape == 1 {
                            let TypeCheck::ParameterizedCollection { arguments, .. } =
                                node.resolved()
                            else {
                                panic!("Mapping")
                            };
                            assert!(std::ptr::eq(
                                arguments[0].0.resolved(),
                                arguments[1].0.resolved()
                            ));
                            &arguments[0].0
                        } else if shape == 2 {
                            let TypeCheck::VarArgs { element: inner, .. } = node.resolved() else {
                                panic!("VarArgs");
                            };
                            inner
                        } else {
                            let TypeCheck::Nullable(inner) = node.resolved() else {
                                panic!("Nullable")
                            };
                            inner
                        };
                    }
                    assert!(matches!(node.resolved(), TypeCheck::Class { id: 42, .. }));
                    drop(result);
                    drop(ty);
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
