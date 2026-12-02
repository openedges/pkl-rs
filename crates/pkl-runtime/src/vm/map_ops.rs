//! Persistent Map updates retain their stored keys and insertion order.
use super::*;
use crate::heap::CollectionKind;

#[derive(Clone, Copy, Debug)]
pub enum Operation {
    PutContains,
    PutClone,
    PutAssociate,
    Remove,
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn blocks(
    blocks: &mut Vec<Vec<Instruction>>,
    metadata: &mut Vec<BlockMetadata>,
) -> BTreeMap<(Arc<str>, Arc<str>), usize> {
    let source = crate::stdlib_sources::base();
    let class = source.text.find("external class Map<").unwrap();
    let start = class
        + source
            .text
            .entire()
            .range(class..)
            .find("external function put<")
            .unwrap();
    let close = start + source.text.entire().range(start..).find("): Map<").unwrap();
    let end = close + source.text.entire().range(close..).find("\n").unwrap();
    let key_start = start
        + source
            .text
            .entire()
            .range(start..end)
            .find("key: NewKey")
            .expect("pinned Map.put key")
        + "key: ".len();
    let key_span = Span::new(key_start, key_start + "NewKey".len());
    let val_start = start
        + source
            .text
            .entire()
            .range(start..end)
            .find("value: NewValue")
            .expect("pinned Map.put value")
        + "value: ".len();
    let val_span = Span::new(val_start, val_start + "NewValue".len());
    let block = blocks.len();
    blocks.push(vec![
        Instruction::LoadLocal(1),
        Instruction::CheckTypeIfGenericArgs(Box::new(TypeCheck::MethodParameter {
            block,
            index: 0,
            name: "NewKey".into(),
            span: key_span,
        })),
        Instruction::Pop,
        Instruction::LoadLocal(0),
        Instruction::CheckTypeIfGenericArgs(Box::new(TypeCheck::MethodParameter {
            block,
            index: 1,
            name: "NewValue".into(),
            span: val_span,
        })),
        Instruction::Pop,
        Instruction::Primitive(primitives::Operation::MapOps(Operation::PutContains)),
        Instruction::Primitive(primitives::Operation::MapOps(Operation::PutClone)),
        Instruction::Primitive(primitives::Operation::MapOps(Operation::PutAssociate)),
        Instruction::Return,
    ]);
    metadata.push(BlockMetadata {
        source: Some(source),
        member: "#Map.put".into(),
        declaration: Some(Span::new(start, end)),
        spans: vec![
            None,
            Some(key_span),
            None,
            None,
            Some(val_span),
            None,
            None,
            None,
            None,
            None,
        ],
        type_parameter_count: 2,
        ..Default::default()
    });
    let remove_start = class
        + metadata[block]
            .source
            .as_ref()
            .unwrap()
            .text
            .entire()
            .range(class..)
            .find("external function remove(")
            .unwrap();
    let source = metadata[block].source.as_ref().unwrap().clone();
    let remove_end = remove_start
        + source
            .text
            .entire()
            .range(remove_start..)
            .find("\n")
            .unwrap();
    let remove_block = blocks.len();
    blocks.push(vec![
        Instruction::Primitive(primitives::Operation::MapOps(Operation::Remove)),
        Instruction::Return,
    ]);
    metadata.push(BlockMetadata {
        source: Some(source),
        member: "#Map.remove".into(),
        declaration: Some(Span::new(remove_start, remove_end)),
        spans: vec![None; 2],
        ..Default::default()
    });
    BTreeMap::from([
        (("Map".into(), "put".into()), block),
        (("Map".into(), "remove".into()), remove_block),
    ])
}

impl Vm {
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    pub(super) fn map_ops(
        &mut self,
        receiver: Value,
        operation: Operation,
    ) -> Result<(), RuntimeError> {
        let source = receiver.as_object()?;
        let locals = &self
            .frames
            .last()
            .ok_or_else(|| invalid("Map.put frame"))?
            .environment
            .locals;
        if matches!(operation, Operation::Remove) {
            let key = locals[locals.len() - 1].clone();
            if self.heap.get(source)?.map_index().len() == 0 {
                self.stack.push(receiver);
            } else {
                self.begin_map_remove(source, key);
            }
            return Ok(());
        }
        let key = locals[locals.len() - 2].clone();
        let value = locals[locals.len() - 1].clone();
        match operation {
            Operation::Remove => unreachable!(),
            Operation::PutContains => {
                if matches!(key, Value::String(_) | Value::Int(_) | Value::Bool(_))
                    && let Ok(old) = self.heap.get(source)
                    && old.collection_kind == CollectionKind::Map
                    && old.parent.is_none()
                    && !old.has_object_collection_key
                    && old.map_key_order().is_none()
                    && let Ok(key_hash) = equality::java_hash_on_heap(&self.heap, &key)
                {
                    let old_len = old.length;
                    let replacing = {
                        let map_index = old.map_index();
                        map_index.assoc_candidates(key_hash).find(|slot| {
                            map_index
                                .entry(*slot)
                                .is_some_and(|e| equality::same_key(&self.heap, &key, &e.key))
                        })
                    };
                    let mut map_index = old.map_index.clone().unwrap_or_default();
                    let key_is_str = matches!(key, Value::String(_));
                    let val_is_str = matches!(value, Value::String(_));
                    let val_is_int = matches!(value, Value::Int(_));
                    let new_len = if let Some(slot) = replacing {
                        map_index.set_entry_value(slot, value);
                        old_len
                    } else {
                        map_index.insert_map_entry(key_hash, true, key, value, |existing_key| {
                            equality::java_hash_on_heap(&self.heap, existing_key)
                        })?;
                        map_index.insertion_order().len()
                    };
                    let target = self.heap.allocate(Object {
                        collection_kind: CollectionKind::Map,
                        length: new_len,
                        has_object_collection_key: false,
                        map_index: Some(map_index),
                        ..Default::default()
                    });
                    if key_is_str && self.verified_strict_collections.len() < 16384 {
                        if old_len == 0
                            || self
                                .verified_strict_collections
                                .contains_key(&(source, FastStrictTypeKey::MapStrAny))
                        {
                            self.verified_strict_collections
                                .insert((target, FastStrictTypeKey::MapStrAny), ());
                        }
                        if val_is_str
                            && (old_len == 0
                                || self
                                    .verified_strict_collections
                                    .contains_key(&(source, FastStrictTypeKey::MapStrStr)))
                        {
                            self.verified_strict_collections
                                .insert((target, FastStrictTypeKey::MapStrStr), ());
                        } else if val_is_int
                            && (old_len == 0
                                || self
                                    .verified_strict_collections
                                    .contains_key(&(source, FastStrictTypeKey::MapStrInt)))
                        {
                            self.verified_strict_collections
                                .insert((target, FastStrictTypeKey::MapStrInt), ());
                        }
                    }
                    self.stack.push(Value::Object(target));
                    let frame = self.frames.last_mut().unwrap();
                    frame.pc = self.program.blocks[frame.block].len() - 1;
                    return Ok(());
                }
                // VmMap.put checks containsKey before associating, including
                // replacement. Separate instructions repeat uncached hashing.
                if self.prepare_map_lookup(source, &key)? {
                    return Ok(());
                }
                self.stack
                    .push(Value::Bool(self.map_value(source, &key)?.is_none()));
            }
            Operation::PutClone => {
                let old = self.heap.get(source)?;
                let target = self.heap.allocate(Object {
                    collection_kind: CollectionKind::Map,
                    length: old.length,
                    has_object_collection_key: old.has_object_collection_key,
                    map_index: old.map_index.clone(),
                    cold: old.map_key_order().map(|order| {
                        Box::new(crate::heap::ObjectCold {
                            map_key_order: Some(Box::new(order.to_vec())),
                            ..crate::heap::ObjectCold::default()
                        })
                    }),
                    ..Default::default()
                });
                self.frames.last_mut().unwrap().builders.push(target);
            }
            Operation::PutAssociate => {
                let target = *self
                    .frames
                    .last()
                    .unwrap()
                    .builders
                    .last()
                    .ok_or_else(|| invalid("Map.put builder"))?;
                if self.prepare_map_association(target, &key)? {
                    return Ok(());
                }
                let Value::Bool(append_order) = self.pop()? else {
                    return Err(invalid("Map.put contains result"));
                };
                self.insert_map_entry_ordered(target, key, value, Some(append_order))?;
                self.frames.last_mut().unwrap().builders.pop();
                // VmMap.put always returns a fresh wrapper, even when an
                // association leaves the same stored key and value identities.
                self.stack.push(Value::Object(target));
            }
        }
        Ok(())
    }
}

impl Vm {
    /// Apply independently completed persistent-trie and captured-order removals.
    pub(super) fn finish_map_remove(
        &mut self,
        source: ObjectId,
        removed: Option<(usize, Option<i32>)>,
        order_position: usize,
    ) -> Result<ObjectId, RuntimeError> {
        let old = self.heap.get(source)?;
        let preserve_implicit_order = old.map_key_order().is_none()
            && removed.is_some_and(|(slot, _)| {
                old.map_index().insertion_order().get(order_position) == Some(&slot)
            });
        let map_index = match removed {
            Some((slot, hash)) => old.map_index().without_matched(hash, slot),
            None => old.map_index().clone(),
        };
        let (length, map_key_order) = if preserve_implicit_order {
            (map_index.insertion_order().len(), None)
        } else {
            let mut order = collections::ordered_members(&self.heap, source)?;
            order.remove(order_position);
            if let Some((rem_slot, _)) = removed {
                for member in &mut order {
                    if let Some(slot) = collections::parse_entry_slot(&member.name) {
                        if slot > rem_slot {
                            member.name = collections::format_entry_internal_name(0, slot - 1);
                        } else if slot == rem_slot {
                            // Entry was removed from the trie while another order slot was removed.
                            member.name = PklString::default();
                        }
                    }
                }
            }
            let len = order.len();
            (len, Some(Box::new(order)))
        };
        let mut has_object_collection_key = false;
        if old.has_object_collection_key {
            map_index.for_each_entry(|entry| {
                if matches!(entry.key, Value::Object(_)) {
                    has_object_collection_key = true;
                }
            });
        }
        let target = self.heap.allocate(Object {
            collection_kind: CollectionKind::Map,
            length,
            has_object_collection_key,
            map_index: Some(Box::new(map_index)),
            cold: map_key_order.map(|order| {
                Box::new(crate::heap::ObjectCold {
                    map_key_order: Some(order),
                    ..crate::heap::ObjectCold::default()
                })
            }),
            ..Default::default()
        });
        // VmMap.remove calls its constructor directly, including empty results.
        Ok(target)
    }
}
