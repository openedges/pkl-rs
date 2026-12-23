//! Object materialization, strict collection bridges and lazy object adapters.
use super::*;
use crate::heap::{CollectionKind, CollectionMember, CollectionMemberKind};

#[derive(Clone, Debug)]
pub struct Delegate {
    pub source: ObjectId,
    map: bool,
    fallback: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    ToMap,
    ToList,
    ToSet,
    SelectMap,
    ToListing,
    ToDynamic,
    ToMapping,
    ToTyped,
    TypedToDynamic,
    SetAdd,
    Length,
    Identity,
}

impl Operation {
    fn target(self) -> CollectionKind {
        match self {
            Self::ToMap | Self::SelectMap => CollectionKind::Map,
            Self::ToList => CollectionKind::List,
            Self::ToSet => CollectionKind::Set,
            Self::ToListing => CollectionKind::Listing,
            Self::ToMapping => CollectionKind::Mapping,
            Self::ToDynamic => CollectionKind::Dynamic,
            _ => unreachable!(),
        }
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn blocks(
    blocks: &mut Vec<Vec<Instruction>>,
    metadata: &mut Vec<BlockMetadata>,
) -> BTreeMap<(&'static str, &'static str), (usize, usize)> {
    use Operation::*;
    let source = crate::stdlib_sources::base();
    let mut result = BTreeMap::new();
    for (class, name, operation, arity) in [
        ("Typed", "toMap", ToMap, 0),
        ("Dynamic", "toMap", ToMap, 0),
        ("Mapping", "toMap", ToMap, 0),
        ("Dynamic", "toList", ToList, 0),
        ("Listing", "toList", ToList, 0),
        ("Listing", "toSet", ToSet, 0),
        ("Map", "toMap", Identity, 0),
        ("List", "toMap", SelectMap, 2),
        ("Set", "toMap", SelectMap, 2),
        ("List", "toListing", ToListing, 0),
        ("Set", "toListing", ToListing, 0),
        ("List", "toDynamic", ToDynamic, 0),
        ("Set", "toDynamic", ToDynamic, 0),
        ("Map", "toDynamic", ToDynamic, 0),
        ("Map", "toMapping", ToMapping, 0),
        ("Typed", "toDynamic", TypedToDynamic, 0),
        ("Dynamic", "toTyped", ToTyped, 1),
        ("Map", "toTyped", ToTyped, 1),
        ("Set", "add", SetAdd, 1),
        ("Dynamic", "length", Length, 0),
    ] {
        let class_marker = match class {
            "Typed" | "Dynamic" => format!("class {class} extends"),
            _ => format!("class {class}<"),
        };
        let class_start = source.text.find(&class_marker).unwrap();
        let class_end = class_start
            + source
                .text
                .entire()
                .range(class_start..)
                .find("\n}")
                .unwrap();
        let start = class_start
            + source
                .text
                .entire()
                .range(class_start..class_end)
                .find(&format!("external function {name}"))
                .unwrap();
        let end = start + source.text.entire().range(start..).find("\n").unwrap();
        let block = blocks.len();
        let mut code = Vec::new();
        let mut spans = Vec::new();
        let type_parameter_count = match operation {
            SelectMap => 2,
            ToTyped | SetAdd => 1,
            _ => 0,
        };
        if operation == SetAdd {
            let elem_start = start
                + source
                    .text
                    .entire()
                    .range(start..end)
                    .find("element: Other")
                    .expect("pinned Set.add element")
                + "element: ".len();
            let elem_span = Span::new(elem_start, elem_start + "Other".len());
            code.extend([
                Instruction::LoadLocal(0),
                Instruction::CheckTypeIfGenericArgs(Box::new(TypeCheck::MethodParameter {
                    block,
                    index: 0,
                    name: "Other".into(),
                    span: elem_span,
                })),
                Instruction::Pop,
            ]);
            spans.extend([None, Some(elem_span), None]);
        }
        if operation == SelectMap {
            for (local, label, ty) in [
                (1, "keyExtractor: ", "(Element) -> Key"),
                (0, "valueExtractor: ", "(Element) -> Value"),
            ] {
                let position =
                    start + source.text.entire().range(start..).find(label).unwrap() + label.len();
                code.extend([
                    Instruction::LoadLocal(local),
                    Instruction::CheckType(Box::new(TypeCheck::Function {
                        parameters: Some(vec![TypeCheck::Any]),
                        result: Box::new(TypeCheck::Any),
                        syntax: true,
                        parameterized: true,
                    })),
                    Instruction::Pop,
                ]);
                spans.extend([None, Some(Span::new(position, position + ty.len())), None]);
            }
        }
        if operation == ToTyped {
            let position = start
                + source
                    .text
                    .entire()
                    .range(start..)
                    .find("Class<Type>")
                    .unwrap();
            code.extend([
                Instruction::LoadLocal(0),
                Instruction::CheckType(Box::new(TypeCheck::MetaClass("Class".into()))),
                Instruction::Pop,
            ]);
            spans.extend([
                None,
                Some(Span::new(position, position + "Class<Type>".len())),
                None,
            ]);
        }
        if matches!(
            operation,
            ToTyped | TypedToDynamic | SetAdd | Length | Identity
        ) {
            code.push(Instruction::ConvertObject(operation));
            if operation == SetAdd {
                // VmSet.add has already performed contains in ConvertObject.
                // Persistent put must not repeat that lookup on the cloned Set.
                code.extend([
                    Instruction::PutSetKey,
                    Instruction::LoadLocal(0),
                    Instruction::AppendStrictElement,
                    Instruction::EndConversion,
                ]);
            }
        } else {
            code.push(Instruction::BeginConversion(operation));
            let next = code.len();
            code.push(Instruction::ConversionNext { end: 0 });
            if operation == SelectMap {
                code.extend([
                    Instruction::Call {
                        arity: 1,
                        method: false,
                    },
                    Instruction::ConversionValue,
                    Instruction::Call {
                        arity: 1,
                        method: false,
                    },
                    Instruction::ConversionPair,
                ]);
            }
            match operation.target() {
                CollectionKind::Map => {
                    code.extend([Instruction::PrepareMapEntry, Instruction::AddMapEntry])
                }
                CollectionKind::Set => {
                    code.extend([Instruction::PrepareSetElement, Instruction::AddSetElement])
                }
                CollectionKind::Mapping | CollectionKind::Dynamic => {
                    code.push(Instruction::AppendConvertedMember)
                }
                _ => code.push(Instruction::AppendStrictElement),
            }
            code.push(Instruction::Jump(next));
            code[next] = Instruction::ConversionNext { end: code.len() };
            code.push(Instruction::EndConversion);
        }
        spans.resize(code.len(), None);
        if operation == SelectMap {
            let ret_start = start
                + source
                    .text
                    .entire()
                    .range(start..)
                    .find("): Map<Key, Value>")
                    .expect("pinned toMap return")
                + "): ".len();
            let ret_span = Span::new(ret_start, ret_start + "Map<Key, Value>".len());
            code.push(Instruction::CheckTypeIfGenericArgs(Box::new(
                TypeCheck::ParameterizedCollection {
                    kind: CollectionKind::Map,
                    arguments: vec![
                        (
                            TypeCheck::MethodParameter {
                                block,
                                index: 0,
                                name: "Key".into(),
                                span: ret_span,
                            },
                            ret_span,
                        ),
                        (
                            TypeCheck::MethodParameter {
                                block,
                                index: 1,
                                name: "Value".into(),
                                span: ret_span,
                            },
                            ret_span,
                        ),
                    ],
                },
            )));
            spans.push(Some(ret_span));
        } else if operation == ToTyped {
            let ret_start = start
                + source
                    .text
                    .entire()
                    .range(start..end)
                    .find("): ")
                    .expect("pinned toTyped return")
                + "): ".len();
            let ret_span = Span::new(ret_start, end);
            code.push(Instruction::CheckTypeIfGenericArgs(Box::new(
                TypeCheck::MethodParameter {
                    block,
                    index: 0,
                    name: "Type".into(),
                    span: ret_span,
                },
            )));
            spans.push(Some(ret_span));
        }
        code.push(Instruction::Return);
        spans.push(None);
        blocks.push(code);
        metadata.push(BlockMetadata {
            source: Some(source.clone()),
            member: format!("#{class}.{name}").into(),
            declaration: Some(Span::new(start, end)),
            spans,
            type_parameter_count,
            ..Default::default()
        });
        result.insert((class, name), (block, arity));
    }
    result
}

pub(super) struct Run {
    operation: Operation,
    source: ObjectId,
    members: Vec<collections::RenderMember>,
    next: usize,
    shallow: bool,
    selective: bool,
    strict: bool,
    seen: Vec<CollectionMember>,
    seen_has_object: bool,
    seen_str_index: Option<crate::heap::FastMap<(bool, PklString), ()>>,
    seen_int_index: Option<crate::heap::FastMap<(bool, i64), ()>>,
    current: Option<Value>,
    key: Option<Value>,
    kind: CollectionMemberKind,
}
impl Run {
    pub(super) fn roots(&self, roots: &mut Vec<Value>) {
        roots.push(Value::Object(self.source));
        roots.extend(self.members.iter().map(|m| m.descriptor.key.clone()));
        roots.extend(self.seen.iter().map(|m| m.key.clone()));
        roots.extend(self.current.iter().chain(self.key.iter()).cloned());
    }
}

impl Vm {
    pub(super) fn conversion_method(
        &mut self,
        receiver: Value,
        name: &PklString,
    ) -> Result<bool, RuntimeError> {
        let Some(name) = name.as_str() else {
            return Ok(false);
        };
        let Value::Object(source) = receiver else {
            return Ok(false);
        };
        let object = self.heap.get(source)?;
        // Pair's heap prototype has a class definition, but VmPair extends Any,
        // not Typed. Reject its conversion/lookup dispatch before arguments run.
        if object.pair().is_some() {
            return Ok(false);
        }
        let class: &'static str = if object.is_module
            || (object.collection_kind == CollectionKind::Dynamic
                && collections::is_typed_class(&self.heap, source)?)
        {
            "Typed"
        } else if object.reference().is_none() && object.pair().is_none() {
            match object.collection_kind {
                CollectionKind::Dynamic => "Dynamic",
                CollectionKind::Listing => "Listing",
                CollectionKind::Mapping => "Mapping",
                CollectionKind::List => "List",
                CollectionKind::Map => "Map",
                CollectionKind::Set => "Set",
            }
        } else {
            return Ok(false);
        };
        if class == "Typed"
            && matches!(name, "hasProperty" | "getProperty" | "getPropertyOrNull")
            && !self.typed_has_property_available(source)?
        {
            return Ok(false);
        }
        let Some(&(block, arity)) = self.program.conversion_blocks.get(&(class, name)) else {
            return Ok(false);
        };
        if class == "Dynamic" && name == "toMap" && self.try_cached_dynamic_to_map_call(source)? {
            return Ok(true);
        }
        let callable = self.heap.allocate(Object {
            function: Some(Function {
                block,
                arity,
                method: true,
                captured_this: Some(receiver),
            }),
            ..Default::default()
        });
        self.stack.push(Value::Function(callable));
        Ok(true)
    }

    // At this point lookup has already ruled out user-defined methods.
    fn try_cached_dynamic_to_map_call(&mut self, source: ObjectId) -> Result<bool, RuntimeError> {
        // GetMethod is already charged. Skip both prepares, Call, BeginConversion and Return.
        const EXTRA: usize = 5;
        if self.step_budget < EXTRA
            || self.profiling_enabled
            || self.active_type_trackers != 0
            || self.frames.len() >= 4096
        {
            return Ok(false);
        }
        let Some(frame) = self.frames.last() else {
            return Ok(false);
        };
        let Some(pc) = frame.pc.checked_sub(1) else {
            return Ok(false);
        };
        let Some(code) = self.program.blocks.get(frame.block) else {
            return Ok(false);
        };
        if frame.method_call_site.is_some()
            || !matches!(code.get(pc), Some(Instruction::GetMethod(name)) if name == "toMap")
            || nullary_call_len(code, pc) != 4
        {
            return Ok(false);
        }
        let obj = self.heap.get(source)?;
        if obj.members.len() > 256
            || obj.members.len() != obj.cache_slots.len()
            || obj.has_evaluating_keys()
            || obj.cache_index.is_rehash_incomplete()
            || obj
                .collection_members
                .iter()
                .any(|m| m.kind != CollectionMemberKind::Property)
        {
            return Ok(false);
        }
        // A cold virtual call must install its receiver class for deprecation tracking.
        let Some(owner) = frame
            .environment
            .executable_owner
            .or_else(|| self.executable_roots.get(&frame.block).copied())
        else {
            return Ok(false);
        };
        let Some(cache) = self
            .heap
            .existing_method_call_cache(owner, (frame.block, pc))?
        else {
            return Ok(false);
        };
        let warm = cache.is_megamorphic()
            || match self.heap.object_class(source)? {
                Some(class) => cache.contains_declared_class(class),
                None => cache.contains_builtin_class(classes::BuiltinClass::Dynamic),
            };
        if !warm {
            return Ok(false);
        }
        let Some(map) = self.try_fast_to_map_sync(source, true)? else {
            return Ok(false);
        };
        self.frames.last_mut().unwrap().pc += 3;
        self.step_budget -= EXTRA;
        self.instructions += EXTRA as u64;
        self.stack.push(Value::Object(map));
        Ok(true)
    }

    pub(super) fn conversion_receiver(&self) -> Result<ObjectId, RuntimeError> {
        self.frames
            .last()
            .and_then(|f| f.environment.this_value.as_ref())
            .ok_or_else(|| invalid("conversion receiver"))?
            .as_object()
    }
    pub(super) fn conversion_argument(&self, depth: usize) -> Result<Value, RuntimeError> {
        let locals = &self
            .frames
            .last()
            .ok_or_else(|| invalid("conversion frame"))?
            .environment
            .locals;
        locals
            .get(locals.len().wrapping_sub(depth + 1))
            .cloned()
            .ok_or_else(|| invalid("conversion argument"))
    }
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn try_fast_to_map_sync(
        &mut self,
        source: ObjectId,
        assume_shallow_forced: bool,
    ) -> Result<Option<ObjectId>, RuntimeError> {
        if self.active_type_trackers != 0
            || self.frames.last().is_some_and(|f| f.equality_run.is_some())
        {
            return Ok(None);
        }
        let obj = self.heap.get(source)?;
        let expected_builtin = match obj.collection_kind {
            CollectionKind::Dynamic => classes::BuiltinClass::Dynamic,
            CollectionKind::Mapping => classes::BuiltinClass::Mapping,
            _ => return Ok(None),
        };
        if obj.collection_cast().is_some()
            || obj.is_module
            || obj.class_definition.is_some()
            || obj.pair().is_some()
            || obj.reference().is_some()
            || obj.foreign_map_entry().is_some()
            || obj.has_object_collection_key
            || obj.members.len() > 256
            || obj.members.len() != obj.collection_members.len()
            || !self.instance_class_is_none_or_builtin(obj.instance_class, expected_builtin)
            || !self.parent_is_empty_builtin(obj.parent, obj.collection_kind, expected_builtin)
        {
            return Ok(None);
        }
        // Recheck completed slots by reference. Equal values can have distinct identities.
        let mut all_str_vals = true;
        let mut all_int_vals = true;
        let reusable = obj.collection_kind == CollectionKind::Dynamic
            && obj.members.len() == obj.cache_slots.len()
            && !obj.has_evaluating_keys()
            && !obj.cache_index.is_rehash_incomplete();
        if reusable
            && let Some((last, previous)) = self.last_dynamic_map
            && source == last
            && let Ok(map) = self.heap.get(previous)
            && map.length == obj.members.len()
            && map.map_index().entries().enumerate().all(|(i, entry)| {
                let member = &obj.members[i];
                let Some(current) = fast_indexed_member(obj, i, &member.name, false) else {
                    return false;
                };
                all_str_vals &= matches!(current, Value::String(_));
                all_int_vals &= matches!(current, Value::Int(_));
                current
                    .reference()
                    .is_some_and(|r| Some(r) == entry.value.reference())
                    && std::mem::discriminant(current) == std::mem::discriminant(&entry.value)
            })
        {
            let index = map.map_index().clone();
            return Ok(Some(self.allocate_converted_map(
                index,
                true,
                all_str_vals,
                all_int_vals,
            )));
        }
        let mut map_index = crate::strict_map::MapIndex::default();
        let mut all_str_keys = true;
        all_str_vals = true;
        all_int_vals = true;
        for (idx, member) in obj.members.iter().enumerate() {
            if member.local || member.method {
                continue;
            }
            let cm = &obj.collection_members[idx];
            if cm.name != member.name || (cm.kind != CollectionMemberKind::Property) != member.entry
            {
                return Ok(None);
            }
            if cm.kind == CollectionMemberKind::Element
                || member.hidden()
                || member.external()
                || member.definition()
                || member.abstract_member()
                || (!member.entry && member.name == "default")
            {
                continue;
            }
            if !matches!(cm.key, Value::String(_) | Value::Int(_) | Value::Bool(_)) {
                return Ok(None);
            }
            let cached = fast_collection_value(obj, idx, &cm.name, member.entry, member);
            let Some(value) = cached else {
                // A single shallow force can populate all remaining slots. Retry
                // once, otherwise let the resumable conversion handle the object.
                if !assume_shallow_forced
                    && !obj.forced
                    && self.is_plain_shallow_forceable(source)
                    && self.try_force_plain_object_sync(source)?
                {
                    return self.try_fast_to_map_sync(source, true);
                }
                return Ok(None);
            };
            let key = &cm.key;
            let hash = equality::java_hash_on_heap(&self.heap, key)?;
            if map_index.assoc_candidates(hash).any(|slot| {
                map_index
                    .entry(slot)
                    .is_some_and(|e| equality::same_key(&self.heap, key, &e.key))
            }) {
                return Ok(None);
            }
            all_str_keys &= matches!(key, Value::String(_));
            all_str_vals &= matches!(value, Value::String(_));
            all_int_vals &= matches!(value, Value::Int(_));
            map_index.insert_map_entry(hash, key.clone(), value.clone(), |existing| {
                equality::java_hash_on_heap(&self.heap, existing)
            })?;
        }
        if map_index.len() == 0 {
            return Ok(Some(self.empty_strict_collection(CollectionKind::Map)));
        }
        let remember = reusable
            && all_str_keys
            && map_index.len() == obj.members.len()
            && obj
                .collection_members
                .iter()
                .all(|m| m.kind == CollectionMemberKind::Property);
        let map = self.allocate_converted_map(map_index, all_str_keys, all_str_vals, all_int_vals);
        if remember {
            self.last_dynamic_map = Some((source, map));
        }
        Ok(Some(map))
    }

    fn allocate_converted_map(
        &mut self,
        map_index: crate::strict_map::MapIndex,
        all_str_keys: bool,
        all_str_vals: bool,
        all_int_vals: bool,
    ) -> ObjectId {
        let length = map_index.len();
        self.heap
            .note_external_allocation(length.saturating_mul(std::mem::size_of::<Value>() * 2));
        let map_id = self.heap.allocate(Object {
            collection_kind: CollectionKind::Map,
            length,
            has_object_collection_key: false,
            map_index: Some(Box::new(map_index)),
            ..Default::default()
        });
        if all_str_keys && self.verified_strict_collections.len() < 16384 {
            self.verified_strict_collections
                .insert((map_id, FastStrictTypeKey::MapStrAny), ());
            if all_str_vals {
                self.verified_strict_collections
                    .insert((map_id, FastStrictTypeKey::MapStrStr), ());
            } else if all_int_vals {
                self.verified_strict_collections
                    .insert((map_id, FastStrictTypeKey::MapStrInt), ());
            }
        }
        map_id
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn begin_conversion(&mut self, operation: Operation) -> Result<(), RuntimeError> {
        let source = self.conversion_receiver()?;
        let object = self.heap.get(source)?;
        let kind = object.collection_kind;
        // A shallow force visits the child first. Both cursors read effective
        // values in parent key order, and Dynamic also skips discarded values.
        let selective = match kind {
            CollectionKind::Dynamic => {
                let amended = !object.is_module
                    && !self.parent_is_empty_builtin(
                        object.parent,
                        kind,
                        classes::BuiltinClass::Dynamic,
                    )
                    && !collections::is_typed_class(&self.heap, source)?;
                operation == Operation::ToList || object.length != 0 || amended
            }
            CollectionKind::Mapping if operation == Operation::ToMap => {
                !self.parent_is_empty_builtin(object.parent, kind, classes::BuiltinClass::Mapping)
            }
            _ => false,
        };
        if operation == Operation::ToMap
            && !selective
            && let Some(map_id) = self.try_fast_to_map_sync(source, false)?
        {
            self.stack.push(Value::Object(map_id));
            let frame = self.frames.last_mut().unwrap();
            frame.pc = self.program.blocks[frame.block].len() - 1;
            return Ok(());
        }
        let strict = matches!(
            kind,
            CollectionKind::List | CollectionKind::Set | CollectionKind::Map
        );
        let shallow = !strict && !selective;
        let members = if strict {
            collections::ordered_members(&self.heap, source)?
                .into_iter()
                .map(|descriptor| collections::RenderMember {
                    descriptor,
                    skip: false,
                    code: None,
                })
                .collect()
        } else {
            collections::render_members(&self.heap, source)?
        };
        let builder = self.heap.allocate(Object {
            collection_kind: operation.target(),
            ..Default::default()
        });
        let frame = self.frames.last_mut().unwrap();
        frame.builders.push(builder);
        frame.conversion_run = Some(Box::new(Run {
            operation,
            source,
            members,
            next: 0,
            shallow,
            selective,
            strict,
            seen: Vec::new(),
            seen_has_object: false,
            seen_str_index: None,
            seen_int_index: None,
            current: None,
            key: None,
            kind: CollectionMemberKind::Element,
        }));
        if shallow {
            self.force_shallow_frame(Value::Object(source))?;
        }
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn conversion_next(&mut self, end: usize) -> Result<(), RuntimeError> {
        if self
            .frames
            .last()
            .and_then(|f| f.conversion_run.as_ref())
            .is_some_and(|r| r.shallow)
        {
            self.pop()?;
            let (source, is_to_map) = {
                let run = self
                    .frames
                    .last_mut()
                    .unwrap()
                    .conversion_run
                    .as_mut()
                    .unwrap();
                run.shallow = false;
                (run.source, run.operation == Operation::ToMap)
            };
            if is_to_map && let Some(map_id) = self.try_fast_to_map_sync(source, true)? {
                let frame = self.frames.last_mut().unwrap();
                frame.conversion_run.take();
                frame.builders.pop();
                self.stack.push(Value::Object(map_id));
                frame.pc = self.program.blocks[frame.block].len() - 1;
                return Ok(());
            }
        }
        let (source, operation, member) = loop {
            let run = self
                .frames
                .last_mut()
                .and_then(|f| f.conversion_run.as_mut())
                .ok_or_else(|| invalid("conversion cursor"))?;
            let Some(item) = run.members.get(run.next).cloned() else {
                return self.jump(end);
            };
            let source = run.source;
            let operation = run.operation;
            let member = item.descriptor;
            // Dynamic's element cursor never hashes entry keys or lets them hide an index.
            if run.selective
                && operation == Operation::ToList
                && member.kind != CollectionMemberKind::Element
            {
                run.next += 1;
                continue;
            }
            if !run.strict {
                let key_is_obj = matches!(member.key, Value::Object(_));
                let seen = if !key_is_obj && !run.seen_has_object {
                    let is_prop = member.kind == CollectionMemberKind::Property;
                    let run_mut = self
                        .frames
                        .last_mut()
                        .unwrap()
                        .conversion_run
                        .as_mut()
                        .unwrap();
                    if run_mut.seen_str_index.is_none() && run_mut.seen.len() >= 12 {
                        let mut si = crate::heap::FastMap::default();
                        let mut ii = crate::heap::FastMap::default();
                        for m in &run_mut.seen {
                            let p = m.kind == CollectionMemberKind::Property;
                            match &m.key {
                                Value::String(s) => {
                                    si.insert((p, s.clone()), ());
                                }
                                Value::Int(i) => {
                                    ii.insert((p, i.get()), ());
                                }
                                _ => {}
                            }
                        }
                        run_mut.seen_str_index = Some(si);
                        run_mut.seen_int_index = Some(ii);
                    }
                    let already = match (
                        &member.key,
                        &run_mut.seen_str_index,
                        &run_mut.seen_int_index,
                    ) {
                        (Value::String(s), Some(si), _) => si.contains_key(&(is_prop, s.clone())),
                        (Value::Int(i), _, Some(ii)) => ii.contains_key(&(is_prop, i.get())),
                        _ => run_mut.seen.iter().any(|m| {
                            (m.kind == CollectionMemberKind::Property) == is_prop
                                && equality::same_key(&self.heap, &m.key, &member.key)
                        }),
                    };
                    if !already {
                        match &member.key {
                            Value::String(s) => {
                                if let Some(si) = run_mut.seen_str_index.as_mut() {
                                    si.insert((is_prop, s.clone()), ());
                                }
                            }
                            Value::Int(i) => {
                                if let Some(ii) = run_mut.seen_int_index.as_mut() {
                                    ii.insert((is_prop, i.get()), ());
                                }
                            }
                            _ => {}
                        }
                    }
                    already
                } else {
                    let candidates: Vec<_> = run
                        .seen
                        .iter()
                        .filter(|m| {
                            (m.kind == CollectionMemberKind::Property)
                                == (member.kind == CollectionMemberKind::Property)
                        })
                        .map(|m| m.key.clone())
                        .collect();
                    if self.prepare_keys(vec![member.key.clone()])? {
                        return Ok(());
                    }
                    let hash = self.java_hash(&member.key)?;
                    let candidates = candidates
                        .into_iter()
                        .filter(|value| {
                            self.java_hash(value)
                                .is_ok_and(|other| !hash.zip(other).is_some_and(|(a, b)| a != b))
                        })
                        .collect::<Vec<_>>();
                    if self.search_key(&member.key, candidates.clone())? {
                        return Ok(());
                    }
                    candidates
                        .iter()
                        .any(|key| equality::same_key(&self.heap, key, &member.key))
                };
                let run = self
                    .frames
                    .last_mut()
                    .unwrap()
                    .conversion_run
                    .as_mut()
                    .unwrap();
                run.next += 1;
                if !seen {
                    if key_is_obj {
                        run.seen_has_object = true;
                        run.seen_str_index = None;
                        run.seen_int_index = None;
                    }
                    run.seen.push(member.clone());
                }
                let include = match operation {
                    Operation::ToMap => member.kind != CollectionMemberKind::Element,
                    Operation::ToList | Operation::ToSet => {
                        member.kind == CollectionMemberKind::Element
                    }
                    _ => true,
                };
                if seen || item.skip || !include {
                    continue;
                }
                if run.selective {
                    if operation == Operation::ToMap {
                        self.stack.push(member.key.clone());
                    }
                    return self.force_collection_member(source, member);
                }
            } else {
                self.frames
                    .last_mut()
                    .unwrap()
                    .conversion_run
                    .as_mut()
                    .unwrap()
                    .next += 1;
            }
            break (source, operation, member);
        };
        let value = collections::cached_render_value(&self.heap, source, &member)?
            .ok_or_else(|| invalid("uncached conversion value"))?;
        if operation == Operation::SelectMap {
            let callback = self.conversion_argument(1)?;
            self.frames
                .last_mut()
                .unwrap()
                .conversion_run
                .as_mut()
                .unwrap()
                .current = Some(value.clone());
            self.stack.extend([callback, value]);
        } else if operation == Operation::ToMap {
            self.stack.extend([member.key, value]);
        } else {
            let map_source = self.heap.get(source)?.collection_kind == CollectionKind::Map;
            let run = self
                .frames
                .last_mut()
                .unwrap()
                .conversion_run
                .as_mut()
                .unwrap();
            run.kind = if map_source {
                if operation == Operation::ToDynamic && matches!(member.key, Value::String(_)) {
                    CollectionMemberKind::Property
                } else {
                    CollectionMemberKind::Entry
                }
            } else {
                CollectionMemberKind::Element
            };
            run.key = Some(member.key);
            self.stack.push(value);
        }
        Ok(())
    }

    pub(super) fn conversion_value(&mut self) -> Result<(), RuntimeError> {
        let key = self.pop()?;
        let callback = self.conversion_argument(0)?;
        let run = self
            .frames
            .last_mut()
            .unwrap()
            .conversion_run
            .as_mut()
            .unwrap();
        run.key = Some(key);
        self.stack.extend([callback, run.current.clone().unwrap()]);
        Ok(())
    }
    pub(super) fn conversion_pair(&mut self) -> Result<(), RuntimeError> {
        let value = self.pop()?;
        let run = self
            .frames
            .last_mut()
            .unwrap()
            .conversion_run
            .as_mut()
            .unwrap();
        run.current = None;
        self.stack.extend([run.key.take().unwrap(), value]);
        Ok(())
    }
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn append_converted_member(&mut self) -> Result<(), RuntimeError> {
        let value = self.pop()?;
        let run = self.frames.last().unwrap().conversion_run.as_ref().unwrap();
        let kind = run.kind;
        let key = run.key.clone().unwrap();
        let name = if kind == CollectionMemberKind::Property {
            let Value::String(name) = &key else {
                unreachable!()
            };
            property_identifier(name)
        } else {
            PklString::default()
        };
        let member = Member {
            flags: 0,
            name,
            code: usize::MAX,
            local: false,
            method: false,
            entry: kind != CollectionMemberKind::Property,
            ty: None,
            type_span: None,
            constant: false,
            fixed: false,
        };
        if kind != CollectionMemberKind::Element && self.prepare_insertion(&key, kind)? {
            self.stack.push(value);
            return Ok(());
        }
        self.add_collection_member(
            member,
            (kind != CollectionMemberKind::Element).then_some(key),
            kind,
            Some(value),
        )
    }
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn end_conversion(&mut self) -> Result<(), RuntimeError> {
        let frame = self.frames.last_mut().unwrap();
        frame.conversion_run.take();
        let builder = frame.builders.pop().unwrap();
        let id = self.finish_strict_collection(builder)?;
        self.stack.push(Value::Object(id));
        Ok(())
    }
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn convert_object(&mut self, operation: Operation) -> Result<(), RuntimeError> {
        let source = self.conversion_receiver()?;
        match operation {
            Operation::Identity => self.stack.push(Value::Object(source)),
            Operation::Length => self
                .stack
                .push(Value::Int((self.heap.get(source)?.length as i64).into())),
            Operation::SetAdd => {
                let value = self.conversion_argument(0)?;
                if self.prepare_set_lookup(source, &value)? {
                    return Ok(());
                }
                if self.set_contains(source, &value)? {
                    self.stack.push(Value::Object(source));
                    let frame = self.frames.last_mut().unwrap();
                    frame.pc = self.program.blocks[frame.block].len() - 1;
                } else {
                    let mut copy = self.heap.get(source)?.clone();
                    copy.structural_key = None;
                    copy.java_hash = None;
                    copy.forced = false;
                    let builder = self.heap.allocate(copy);
                    self.frames.last_mut().unwrap().builders.push(builder);
                    self.stack.push(value);
                }
            }
            Operation::TypedToDynamic | Operation::ToTyped => {
                self.convert_delegating_object(source, operation)?
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    fn convert_delegating_object(
        &mut self,
        source: ObjectId,
        operation: Operation,
    ) -> Result<(), RuntimeError> {
        let typed = operation == Operation::ToTyped;
        let (parent, class, properties) = if typed {
            let Value::Class(class) = self.conversion_argument(0)? else {
                return Err(invalid("checked conversion class"));
            };
            let base = self.canonical_builtin_class(classes::BuiltinClass::Typed);
            if !self.heap.is_subclass(class, base) {
                return Err(RuntimeError::new(
                    ErrorKind::Type,
                    format!(
                        "Class `{}` is not a subtype of `Typed`.",
                        self.heap.class_display_name(class)?
                    ),
                ));
            }
            let parent = self.heap.get_class(class)?.prototype;
            let declaration = self
                .heap
                .get(parent)?
                .class_definition
                .as_ref()
                .ok_or_else(|| invalid("conversion class prototype"))?;
            self.check_class_instantiable(declaration)?;
            (parent, Some(class), parent)
        } else {
            let dynamic = self.canonical_builtin_class(classes::BuiltinClass::Dynamic);
            let parent = self.heap.get_class(dynamic)?.prototype;
            let class = self
                .heap
                .object_class(source)?
                .ok_or_else(|| invalid("Typed conversion class"))?;
            (parent, None, self.heap.get_class(class)?.prototype)
        };
        let mut chain = Vec::new();
        let mut current = Some(properties);
        while let Some(owner) = current {
            chain.push(owner);
            current = self.heap.get(owner)?.parent;
        }
        let mut names = BTreeSet::new();
        let mut members = Vec::new();
        for owner in chain.into_iter().rev() {
            for member in &self.heap.get(owner)?.members {
                if member.entry
                    || member.local
                    || member.method
                    || member.definition()
                    || !names.insert(member.name.clone())
                    || collections::hidden_property(&self.heap, properties, &member.name, false)?
                {
                    continue;
                }
                members.push(Member {
                    name: member.name.clone(),
                    code: self.program.conversion_delegate_block,
                    flags: 0,
                    entry: false,
                    local: false,
                    method: false,
                    ty: None,
                    type_span: None,
                    constant: false,
                    fixed: false,
                });
            }
        }
        let map = self.heap.get(source)?.collection_kind == CollectionKind::Map;
        let result = self.heap.allocate(Object {
            parent: Some(parent),
            instance_class: class,
            members: members.into(),
            cold: Some(Box::new(crate::heap::ObjectCold {
                conversion_delegate: Some(Box::new(Delegate {
                    source,
                    map,
                    fallback: typed,
                })),
                ..crate::heap::ObjectCold::default()
            })),
            ..Default::default()
        });
        self.stack.push(Value::Object(result));
        Ok(())
    }

    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn read_conversion_property(&mut self) -> Result<(), RuntimeError> {
        let force = self
            .frames
            .last()
            .and_then(|f| f.force.as_ref())
            .ok_or_else(|| invalid("delegating property frame"))?;
        let owner = force.owner;
        let name = force.name.clone();
        let delegate = self
            .heap
            .get(owner)?
            .conversion_delegate()
            .ok_or_else(|| invalid("delegating property owner"))?
            .clone();
        if delegate.map {
            let key = Value::string(name.clone());
            if self.prepare_map_lookup(delegate.source, &key)? {
                return Ok(());
            }
            if let Some(value) = self.map_value(delegate.source, &key)? {
                self.stack.push(value);
                return Ok(());
            }
        } else {
            let mut current = Some(delegate.source);
            while let Some(id) = current {
                let object = self.heap.get(id)?;
                if object
                    .members
                    .iter()
                    .any(|m| m.name == name && !m.local && !m.entry && !m.method)
                {
                    return self.force(delegate.source, delegate.source, name, false, true, false);
                }
                current = object.parent;
            }
        }
        if delegate.fallback {
            let parent = self
                .heap
                .get(owner)?
                .parent
                .ok_or_else(|| invalid("delegation default"))?;
            self.force(parent, parent, name, false, true, false)
        } else {
            self.force(delegate.source, delegate.source, name, false, true, false)
        }
    }
}

/// Quoted authored identifiers allow NUL, but their lexer forbids LF. Reserve
/// an LF-prefixed namespace for arbitrary UTF-16 strings, escaping LF-bearing
/// strings too. The original descriptor key remains the public property name.
pub(super) fn property_identifier(name: &PklString) -> PklString {
    if !name.encode_utf16().any(|unit| unit == u16::from(b'\n')) {
        return name.clone();
    }
    format!("\nproperty:{:?}", name.encode_utf16().collect::<Vec<_>>()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(vm: &mut Vm) -> Value {
        result_with_roots(vm, &[])
    }
    fn result_with_roots(vm: &mut Vm, roots: &[Value]) -> Value {
        loop {
            vm.collect(roots);
            match vm.poll(1) {
                VmPoll::Yielded => {}
                VmPoll::Ready(value) => return value.unwrap(),
                event => panic!("{event:?}"),
            }
        }
    }

    fn source(kind: CollectionKind) -> Vec<Instruction> {
        use Instruction as I;
        if kind == CollectionKind::List {
            return vec![
                I::Constant(Value::Int(1.into())),
                I::MakeList { length: 1 },
                I::Return,
            ];
        }
        let mut code = vec![I::BeginCollection {
            kind,
            has_parent: false,
            specialized: true,
        }];
        if kind == CollectionKind::Map {
            code.push(I::Constant(Value::string("key")));
        }
        code.push(I::Constant(Value::Int(1.into())));
        code.extend(if kind == CollectionKind::Map {
            vec![I::PrepareMapEntry, I::AddMapEntry]
        } else {
            vec![I::PrepareSetElement, I::AddSetElement]
        });
        code.extend([I::EndCollection, I::Return]);
        code
    }

    #[test]
    fn dynamic_conversions_only_read_selected_values() {
        let source = r#"m = new Dynamic { a = 1; throw("elem") }.toMap()["a"]
l = new Dynamic { a = throw("prop"); ["a"] = throw("entry"); 1 }.toList()[0]"#;
        for name in ["m", "l"] {
            let value =
                crate::evaluation::scalar_expression(source, "file:///test.pkl", "test", name);
            assert_eq!(value.unwrap(), "1");
        }
    }

    #[test]
    fn dynamic_to_list_ignores_entry_keys_before_hashing_and_deduplication() {
        let source = r#"
local parent = new Dynamic { [new Dynamic { x = throw("key") }] = 2 }
empty = parent.toList().length
element = (new Dynamic { [0] = 7 }) { 3 }.toList()[0]
overridden = (new Dynamic { throw("old") }) { [0] = 3 }.toList()[0]
"#;
        for (name, expected) in [("empty", "0"), ("element", "3"), ("overridden", "3")] {
            let value =
                crate::evaluation::scalar_expression(source, "file:///test.pkl", "test", name);
            assert_eq!(value.unwrap(), expected);
        }
    }

    #[test]
    fn cached_dynamic_to_map_obeys_the_call_budget_and_returns_fresh_maps() {
        let parsed = crate::parser::parse_module(
            r#"
function copy(o) = o.toMap()
obj = new Dynamic { Aa = 1; BB = null }
warm = copy(obj)
short = copy(obj)
full = copy(obj)
lazyResult = copy(new Dynamic { first = throw("first"); last = throw("last") })
"#,
        )
        .unwrap();
        let program = compile_module(&crate::resolver::resolve_module(&parsed).unwrap()).unwrap();
        let mut vm = Vm::new(program.clone());
        vm.start(program.entry, vec![]).unwrap();
        let module = result(&mut vm);
        let id = module.as_object().unwrap();
        let roots = std::slice::from_ref(&module);
        vm.start_member(id, "warm").unwrap();
        let warm = result_with_roots(&mut vm, roots);

        for (name, budget) in [("short", 5), ("full", 6)] {
            vm.start_member(id, name).unwrap();
            while !vm.frames.last().is_some_and(|frame| {
                matches!(vm.program.blocks[frame.block].get(frame.pc), Some(Instruction::GetMethod(method)) if method == "toMap")
            }) {
                assert!(matches!(vm.poll(1), VmPoll::Yielded));
            }
            vm.collect(roots);
            let before = vm.instructions_executed();
            let depth = vm.frames.len();
            assert!(matches!(vm.poll(budget), VmPoll::Yielded));
            assert_eq!(vm.instructions_executed() - before, budget as u64);
            assert_eq!(vm.frames.len(), depth + usize::from(budget == 5));
            if budget == 6 {
                // Only the result Map is needed on a warm call.
                assert_eq!(vm.heap.allocations_since_gc(), 1);
            }
            let map = result_with_roots(&mut vm, roots);
            assert_ne!(map, warm);
            let obj = map.as_object().unwrap();
            assert_eq!(
                vm.map_value(obj, &Value::String("Aa".into())).unwrap(),
                Some(Value::Int(1.into()))
            );
            assert_eq!(
                vm.map_value(obj, &Value::String("BB".into())).unwrap(),
                Some(Value::Null)
            );
        }
        vm.start_member(id, "lazyResult").unwrap();
        let VmPoll::Ready(Err(error)) = vm.poll(100_000) else {
            panic!("expected the first property to fail")
        };
        assert!(error.message.contains("first"));
    }

    #[test]
    fn repeated_to_map_shares_storage_only_while_the_same_slots_are_current() {
        let parsed = crate::parser::parse_module(
            r#"obj = new Dynamic { Aa = "old"; BB = null }
first = obj.toMap()
second = obj.toMap()"#,
        )
        .unwrap();
        let program = compile_module(&crate::resolver::resolve_module(&parsed).unwrap()).unwrap();
        let mut vm = Vm::new(program.clone());
        vm.start(program.entry, vec![]).unwrap();
        let module = result(&mut vm).as_object().unwrap();
        let mut get = |name| {
            vm.start_member(module, name).unwrap();
            let VmPoll::Ready(Ok(Value::Object(id))) = vm.poll(100_000) else {
                panic!("expected object {name}");
            };
            id
        };
        let source = get("obj");
        let first = get("first");
        let second = get("second");
        assert_ne!(first, second);
        assert!(std::ptr::eq(
            vm.heap.get(first).unwrap().map_index().entry(0).unwrap(),
            vm.heap.get(second).unwrap().map_index().entry(0).unwrap(),
        ));

        // A new value with the same text must keep its own boxed identity.
        let replacement = Value::string("old");
        let key = Value::string("Aa");
        let obj = vm.heap.get_mut(source).unwrap();
        let slot = obj
            .cache_slots
            .iter_mut()
            .find(|s| s.key.name == "Aa")
            .unwrap();
        slot.value = replacement.clone();
        let third = vm.try_fast_to_map_sync(source, true).unwrap().unwrap();
        assert_eq!(
            vm.map_value(third, &key).unwrap().unwrap().reference(),
            replacement.reference()
        );
        assert_ne!(
            vm.map_value(first, &key).unwrap().unwrap().reference(),
            replacement.reference()
        );
        assert_eq!(
            vm.map_value(third, &Value::string("BB")).unwrap(),
            Some(Value::Null)
        );
        vm.collect(&[]);
        assert!(vm.heap.get(source).is_err());
        assert!(vm.heap.get(third).is_err());
    }

    #[test]
    fn synthetic_results_keep_values_without_retaining_source_or_environment() {
        use Instruction as I;
        for (kind, method) in [
            (CollectionKind::List, "toListing"),
            (CollectionKind::Set, "toListing"),
            (CollectionKind::List, "toDynamic"),
            (CollectionKind::Set, "toDynamic"),
            (CollectionKind::Map, "toMapping"),
            (CollectionKind::Map, "toDynamic"),
        ] {
            let program = Arc::new(Program::new(vec![
                source(kind),
                vec![
                    I::Input(0),
                    I::GetMethod(method.into()),
                    I::Call {
                        arity: 0,
                        method: true,
                    },
                    I::Return,
                ],
                vec![I::Constant(Value::Null), I::Return],
            ]));
            let mut vm = Vm::new(program);
            vm.start(0, vec![]).unwrap();
            let original = result(&mut vm);
            let original_id = original.as_object().unwrap();
            vm.start(1, vec![original]).unwrap();
            let converted = result(&mut vm);
            let converted_id = converted.as_object().unwrap();
            assert_ne!(original_id, converted_id);
            vm.start(2, vec![]).unwrap();
            assert_eq!(
                result_with_roots(&mut vm, std::slice::from_ref(&converted)),
                Value::Null
            );
            vm.collect(std::slice::from_ref(&converted));
            assert!(vm.heap.get(original_id).is_err(), "{kind:?}.{method}");
            let object = vm.heap.get(converted_id).unwrap();
            assert!(object.member_environments.is_empty());
            assert!(object.conversion_delegate().is_none());
            assert_eq!(object.member_values.len(), 1);
            assert_eq!(
                object.member_values.values().next(),
                Some(&Value::Int(1.into()))
            );
            vm.collect(&[]);
            assert!(vm.heap.get(converted_id).is_err());
            vm.close();
            assert_eq!(vm.heap_stats().slots, 0);
        }
    }

    #[test]
    fn map_identity_and_set_duplicate_add_preserve_original_handles() {
        use Instruction as I;
        for (kind, method, argument) in [
            (CollectionKind::Map, "toMap", None),
            (CollectionKind::Set, "add", Some(Value::Int(1.into()))),
        ] {
            let mut call = vec![I::Input(0), I::GetMethod(method.into())];
            if let Some(value) = &argument {
                call.push(I::Constant(value.clone()));
            }
            call.extend([
                I::Call {
                    arity: usize::from(argument.is_some()),
                    method: true,
                },
                I::Return,
            ]);
            let mut vm = Vm::new(Arc::new(Program::new(vec![source(kind), call])));
            vm.start(0, vec![]).unwrap();
            let original = result(&mut vm);
            vm.start(1, vec![original.clone()]).unwrap();
            assert_eq!(result(&mut vm), original);
            vm.close();
            assert_eq!(vm.heap_stats().slots, 0);
        }
    }
}
